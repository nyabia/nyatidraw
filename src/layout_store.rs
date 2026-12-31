//! Process-wide workspace preferences; never part of a project transaction.
use nyatidraw_api::DockTree;
use nyatidraw_editor_ui::{
    layout_codec::{decode, encode},
    layout_store::PanelHeights,
};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
};

const MAX_BYTES: usize = 4096;

pub(crate) fn settings_path() -> Option<PathBuf> {
    std::env::var_os("NAYATI_LAYOUT_PATH")
        .map(PathBuf::from)
        .or_else(|| application_data().map(|base| base.join("NyatiDraw").join("workspace.layout")))
}

fn read_heights(path: &Path) -> std::io::Result<Option<[u16; 12]>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(33).read_to_end(&mut bytes)?;
    let combined_brush = bytes.len() == 28 && bytes.starts_with(b"NYHIGH01");
    if !(combined_brush || (bytes.len() == 32 && bytes.starts_with(b"NYHIGH02"))) {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    let mut values = [0; 12];
    for (slot, pair) in values.iter_mut().zip(bytes[8..].as_chunks::<2>().0) {
        let height = u16::from_le_bytes([pair[0], pair[1]]);
        if height != 0 && !(64..=4096).contains(&height) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        *slot = height;
    }
    if combined_brush {
        values[4] = 0; // The former brush height covered all three sections.
    }
    Ok(Some(values))
}

pub(crate) struct LayoutStore {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}
struct State {
    latest: Vec<u8>,
    pending_appearance: Option<Vec<u8>>,
    pending: bool,
    writing: bool,
    stopping: bool,
    notice: Option<String>,
}

fn legacy_panel_heights(
    path: Option<&Path>,
    saved: Option<&std::io::Result<Option<DockTree>>>,
) -> Option<PanelHeights> {
    if !matches!(saved, Some(Ok(None))) {
        return None;
    }
    // Only an absent layout permits a one-time legacy heights import.
    path.and_then(|path| {
        if !std::fs::symlink_metadata(path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return None;
        }
        read_heights(&path.with_extension("heights"))
            .ok()
            .flatten()
            .filter(|values| values.iter().any(|value| *value != 0))
            .map(|values| PanelHeights { values })
    })
}

fn initial_state(saved: Option<std::io::Result<Option<DockTree>>>) -> (Arc<Shared>, DockTree) {
    let (tree, notice) = match saved {
        Some(Ok(Some(tree))) => {
            println!("native-layout event=loaded");
            (tree, None)
        }
        Some(Ok(None)) => (DockTree::safe_default(), None),
        Some(Err(error)) => {
            eprintln!("native-layout event=recovered error={error}");
            (
                DockTree::safe_default(),
                Some(
                    "화면 배치를 읽지 못해 기본 배치로 열었습니다. 작품에는 영향이 없습니다."
                        .into(),
                ),
            )
        }
        None => (
            DockTree::safe_default(),
            Some("화면 배치를 저장할 사용자 설정 경로가 없습니다.".into()),
        ),
    };
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            latest: encode(&tree),
            pending_appearance: None,
            pending: false,
            writing: false,
            stopping: false,
            notice,
        }),
        changed: Condvar::new(),
    });
    (shared, tree)
}

impl LayoutStore {
    pub(crate) fn open(
        notify: Arc<dyn Fn() + Send + Sync>,
    ) -> (Self, DockTree, Option<PanelHeights>) {
        // The explicit override keeps scratch acceptance away from user preferences.
        let path = settings_path();
        let saved = path.as_deref().map(load);
        let legacy_heights = legacy_panel_heights(path.as_deref(), saved.as_ref());
        let (shared, tree) = initial_state(saved);
        let task = shared.clone();
        let worker = std::thread::Builder::new().name("nyatidraw-layout".into()).spawn(move || {
            loop {
                let mut state = task.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                while !state.pending && state.pending_appearance.is_none() && !state.stopping {
                    state = task.changed.wait(state).unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                if !state.pending && state.pending_appearance.is_none() { break; }
                let bytes = state.pending.then(|| state.latest.clone());
                let appearance = state.pending_appearance.take();
                state.pending = false;
                state.writing = true;
                drop(state);
                let result = path.as_deref().ok_or_else(|| std::io::Error::other("user settings path missing"))
                    .and_then(|path| {
                        if let Some(bytes) = &bytes { replace(path, bytes)?; }
                        if let Some(appearance) = &appearance { replace(&path.with_extension("appearance"), appearance)?; }
                        Ok(())
                    });
                let mut state = task.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                state.writing = false;
                state.notice = result.err().map(|error| {
                    eprintln!("native-layout event=save-failed error={error}");
                    "화면 설정을 저장하지 못했습니다. 설정을 다시 변경해 재시도하세요. 작품 저장은 별개입니다.".into()
                });
                if state.notice.is_none() {
                    println!("native-layout event=saved bytes={} appearance={}", bytes.as_ref().map_or(0, Vec::len), appearance.is_some());
                }
                task.changed.notify_all();
                drop(state);
                notify();
            }
        }).ok();
        if worker.is_none() {
            shared
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .notice = Some(
                "화면 배치 저장 작업을 시작하지 못했습니다. 앱을 다시 열어 재시도하세요.".into(),
            );
        }
        (Self { shared, worker }, tree, legacy_heights)
    }

    pub(crate) fn submit(&self, tree: &DockTree) {
        if self.worker.is_none() {
            return;
        }
        let bytes = encode(tree);
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if bytes == state.latest && state.notice.is_none() {
            return;
        }
        state.latest = bytes;
        state.pending = true;
        self.shared.changed.notify_one();
    }

    pub(crate) fn notice(&self) -> Option<String> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .notice
            .clone()
    }

    pub(crate) fn submit_appearance(
        &self,
        appearance: crate::workspace_appearance::WorkspaceAppearance,
    ) {
        if self.worker.is_none() {
            return;
        }
        let Some(bytes) = appearance.encode() else {
            return;
        };
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pending_appearance = Some(bytes);
        self.shared.changed.notify_one();
    }

    /// Only the background close owner waits; UI and renderer merely submit.
    pub(crate) fn flush(&self) {
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while state.pending || state.pending_appearance.is_some() || state.writing {
            state = self
                .shared
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

impl Drop for LayoutStore {
    fn drop(&mut self) {
        self.shared
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stopping = true;
        self.shared.changed.notify_one();
        // The weak UI notification may temporarily own the final bridge on
        // this thread. It must not join itself when that bridge is released.
        if let Some(worker) = self.worker.take()
            && worker.thread().id() != std::thread::current().id()
        {
            let _ = worker.join();
        }
    }
}

fn load(path: &Path) -> std::io::Result<Option<DockTree>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(u64::try_from(MAX_BYTES + 1).unwrap())
        .read_to_end(&mut bytes)?;
    decode(&bytes)
        .map(Some)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{error:?}")))
}

pub(crate) fn replace(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let (temporary, mut file) = loop {
        let nonce = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".nyatidraw-preferences-{}-{nonce}.tmp",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => break (temporary, file),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| replace_file(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows::{
        Win32::Storage::FileSystem::{
            MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
        },
        core::PCWSTR,
    };
    let source: Vec<_> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<_> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // SAFETY: both paths are owned, NUL-terminated UTF-16 buffers alive for this call.
    unsafe {
        MoveFileExW(
            PCWSTR(source.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(std::io::Error::other)
}

#[cfg(unix)]
pub(crate) fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::rename(source, destination)
}

#[cfg(windows)]
pub(crate) fn application_data() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) fn application_data() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join("Library/Application Support"))
}

#[cfg(target_os = "linux")]
pub(crate) fn application_data() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::home_dir().map(|home| home.join(".local/share")))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_heights_seed_only_an_absent_dock_tree() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "nyatidraw-dock-migration-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&directory).unwrap();
        let layout = directory.join("workspace.layout");
        let heights = layout.with_extension("heights");
        for (magic, slots, expected_brush) in [("NYHIGH01", 10, 0), ("NYHIGH02", 12, 320)] {
            let mut bytes = magic.as_bytes().to_vec();
            let values = [240_u16, 0, 0, 0, 320, 0, 0, 0, 0, 0, 0, 0];
            bytes.extend(values[..slots].iter().flat_map(|value| value.to_le_bytes()));
            std::fs::write(&heights, &bytes).unwrap();
            let imported = legacy_panel_heights(Some(&layout), Some(&load(&layout))).unwrap();
            assert_eq!(imported.values[0], values[0]);
            assert_eq!(imported.values[4], expected_brush);

            for saved in [encode(&DockTree::safe_default()), b"damaged tree".to_vec()] {
                std::fs::write(&layout, &saved).unwrap();
                assert!(legacy_panel_heights(Some(&layout), Some(&load(&layout))).is_none());
                assert_eq!(std::fs::read(&layout).unwrap(), saved);
            }
            assert_eq!(std::fs::read(&heights).unwrap(), bytes);
            std::fs::remove_file(&layout).unwrap();
        }
        std::fs::remove_file(heights).unwrap();
        std::fs::remove_dir(directory).unwrap();
    }
}
