//! Installation updates never own artwork and never terminate a live writer.
use crate::live_ink::{CloseStatus, ExportStatus, LiveInkBridge};
use std::{
    fs::{File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    thread,
};
use velopack::{UpdateCheck, UpdateManager, VelopackAsset, sources::GithubSource};

static UPDATER: OnceLock<Arc<Updater>> = OnceLock::new();
static ADMISSION: OnceLock<Mutex<Admission>> = OnceLock::new();

struct Admission {
    root: PathBuf,
    version: String,
    owner: File,
    failed_gate: Option<File>,
}

fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

impl Admission {
    fn open(root: PathBuf, version: String) -> Result<Self, String> {
        let gate = lock_file(&root.join(".nyatidraw-update-gate")).map_err(|e| e.to_string())?;
        gate.lock().map_err(|e| e.to_string())?;
        let ticket = root.join(".nyatidraw-update-pending");
        match std::fs::read_to_string(&ticket) {
            Ok(contents) => {
                let mut versions = contents.lines();
                let from = versions.next();
                let target = versions.next();
                if from.is_some() && target == Some(version.as_str()) && versions.next().is_none() {
                    std::fs::remove_file(&ticket).map_err(|e| e.to_string())?;
                } else {
                    return Err(format!(
                        "업데이트가 진행 중이거나 완료되지 않았습니다. 업데이트 프로그램이 종료되었는지 확인하고 모든 NyatiDraw 창을 닫은 뒤 다시 설치하세요. 복구가 필요하면 업데이트 프로그램이 종료된 것을 확인한 후 이 파일을 삭제하세요: {}",
                        ticket.display()
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        let owner = lock_file(&root.join(".nyatidraw-update-owners")).map_err(|e| e.to_string())?;
        owner.lock_shared().map_err(|e| e.to_string())?;
        Ok(Self {
            root,
            version,
            owner,
            failed_gate: None,
        })
    }

    fn begin_update(&mut self, target: &str) -> Result<File, String> {
        if self.failed_gate.is_some() {
            return Err(
                "업데이트 소유권을 복구하지 못했습니다. 앱을 종료한 뒤 다시 열어주세요".into(),
            );
        }
        let gate =
            lock_file(&self.root.join(".nyatidraw-update-gate")).map_err(|e| e.to_string())?;
        gate.lock().map_err(|e| e.to_string())?;
        let owner = &self.owner;
        if let Err(error) = owner.unlock() {
            self.failed_gate = Some(gate);
            return Err(error.to_string());
        }
        if let Err(error) = owner.try_lock() {
            if let Err(restore_error) = owner.lock_shared() {
                self.failed_gate = Some(gate);
                return Err(format!("업데이트 소유권 복구 실패: {restore_error}"));
            }
            return Err(format!(
                "다른 그림 창을 모두 닫은 뒤 업데이트를 다시 시도해주세요: {error}"
            ));
        }
        let ticket = self.root.join(".nyatidraw-update-pending");
        if let Err(error) = crate::layout_store::replace(
            &ticket,
            format!("{}\n{target}\n", self.version).as_bytes(),
        ) {
            if let Err(restore_error) = owner.unlock().and_then(|()| owner.lock_shared()) {
                self.failed_gate = Some(gate);
                return Err(format!("업데이트 소유권 복구 실패: {restore_error}"));
            }
            return Err(error.to_string());
        }
        Ok(gate)
    }

    fn cancel_update(&mut self, gate: File) -> Result<(), String> {
        if let Err(error) = std::fs::remove_file(self.root.join(".nyatidraw-update-pending")) {
            self.failed_gate = Some(gate);
            return Err(error.to_string());
        }
        let owner = &self.owner;
        if let Err(error) = owner.unlock().and_then(|()| owner.lock_shared()) {
            self.failed_gate = Some(gate);
            return Err(error.to_string());
        }
        Ok(())
    }
}

pub(crate) fn admit() -> Result<(), String> {
    use velopack::locator::{LocationContext, auto_locate_app_manifest};
    let locator = match auto_locate_app_manifest(LocationContext::FromCurrentExe) {
        Ok(locator) => locator,
        Err(velopack::Error::NotInstalled(reason)) => {
            let exe = std::env::current_exe().map_err(|error| error.to_string())?;
            let installed = exe.parent().is_some_and(|directory| {
                directory.join("Update.exe").exists()
                    || directory
                        .parent()
                        .is_some_and(|root| root.join("Update.exe").exists())
            });
            if installed {
                return Err(format!("설치 정보를 확인하지 못했습니다: {reason}"));
            }
            return Ok(());
        }
        Err(error) => return Err(error.to_string()),
    };
    if locator.get_manifest_id() != "NyatiDraw" {
        return Err("이 설치의 제품 ID가 일치하지 않습니다".into());
    }
    let admission = Admission::open(
        locator.get_root_dir(),
        locator.get_manifest_version_full_string(),
    )?;
    ADMISSION
        .set(Mutex::new(admission))
        .map_err(|_| "업데이트 소유권이 이미 설정되었습니다".to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Development,
    Checking,
    Current(String),
    Downloading,
    Ready(String),
    Failed(String),
}

struct State {
    status: Status,
    pending: Option<(UpdateManager, VelopackAsset)>,
    restart_requested: bool,
    project_path: Option<PathBuf>,
}

struct Updater {
    state: Mutex<State>,
    live_ink: LiveInkBridge,
}

pub(crate) fn initialize(live_ink: LiveInkBridge) {
    let updater = Arc::new(Updater {
        state: Mutex::new(State {
            status: Status::Development,
            pending: None,
            restart_requested: false,
            project_path: None,
        }),
        live_ink,
    });
    if UPDATER.set(updater).is_ok() {
        check();
    }
}

pub(crate) fn status() -> Status {
    UPDATER.get().map_or(Status::Development, |updater| {
        updater
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status
            .clone()
    })
}

pub(crate) fn set_project_path(path: PathBuf) {
    if let Some(updater) = UPDATER.get() {
        updater
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .project_path = Some(path);
    }
}

pub(crate) fn check() {
    let Some(updater) = UPDATER.get().cloned() else {
        return;
    };
    {
        let mut state = updater
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            state.status,
            Status::Checking | Status::Downloading | Status::Ready(_)
        ) {
            return;
        }
        state.status = Status::Checking;
    }
    updater.live_ink.notify_ui();
    let worker_updater = updater.clone();
    if let Err(error) = thread::Builder::new()
        .name("nyatidraw-update".into())
        .spawn(move || {
            worker_updater.check_and_download();
        })
    {
        updater.publish(Status::Failed(format!(
            "업데이트 확인을 시작하지 못했습니다: {error}"
        )));
    }
}

impl Updater {
    fn publish(&self, status: Status) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .status = status;
        self.live_ink.notify_ui();
    }

    fn check_and_download(&self) {
        let source = GithubSource::new("https://github.com/nyabia/nyatidraw", None, false);
        let Ok(manager) = UpdateManager::new(source, None, None) else {
            self.publish(Status::Development);
            return;
        };
        if manager.get_app_id() != "NyatiDraw" {
            self.publish(Status::Failed(
                "이 설치의 제품 ID가 일치하지 않습니다".into(),
            ));
            return;
        }
        // A completed package remains useful when the next launch is offline.
        if let Some(asset) = manager.get_update_pending_restart() {
            self.ready(manager, asset);
            return;
        }
        match manager.check_for_updates() {
            Ok(UpdateCheck::UpdateAvailable(update)) => {
                if update.TargetFullRelease.PackageId != manager.get_app_id() {
                    self.publish(Status::Failed("다른 제품의 업데이트를 거부했습니다".into()));
                    return;
                }
                self.publish(Status::Downloading);
                match manager.download_updates(&update, None) {
                    Ok(()) => self.ready(manager, update.TargetFullRelease.clone()),
                    Err(error) => self.publish(Status::Failed(format!(
                        "다운로드 실패 · 다시 시도할 수 있습니다: {error}"
                    ))),
                }
            }
            Ok(UpdateCheck::NoUpdateAvailable | UpdateCheck::RemoteIsEmpty) => {
                self.publish(Status::Current(manager.get_current_version_as_string()));
            }
            Err(error) => self.publish(Status::Failed(format!(
                "업데이트 확인 실패 · 현재 버전은 계속 사용할 수 있습니다: {error}"
            ))),
        }
    }

    fn ready(&self, manager: UpdateManager, asset: VelopackAsset) {
        // Also validate packages found in the local cache after an offline launch.
        if asset.PackageId != manager.get_app_id() {
            self.publish(Status::Failed("다른 제품의 업데이트를 거부했습니다".into()));
            return;
        }
        let version = asset.Version.clone();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.pending = Some((manager, asset));
            state.status = Status::Ready(version);
        }
        self.live_ink.notify_ui();
    }
}

pub(crate) fn request_restart() -> bool {
    let Some(updater) = UPDATER.get() else {
        return false;
    };
    let mut state = updater
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.pending.is_none() {
        return false;
    }
    state.restart_requested = true;
    true
}

pub(crate) fn cancel_restart() {
    if let Some(updater) = UPDATER.get() {
        updater
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .restart_requested = false;
    }
}

/// Called only by the parent's ordinary `WM_CLOSE` path after the writer and
/// export have joined.
pub(crate) fn apply_after_saved_close() -> Result<(), String> {
    let Some(updater) = UPDATER.get() else {
        return Ok(());
    };
    let mut state = updater
        .state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if !state.restart_requested {
        return Ok(());
    }
    state.restart_requested = false;
    if updater.live_ink.close_status() != CloseStatus::Ready
        || updater.live_ink.workspace_failed()
        || matches!(
            updater.live_ink.export_status_snapshot(),
            ExportStatus::Failed { .. }
        )
    {
        return Err("작품 저장을 확인한 뒤 업데이트를 다시 시도해주세요".into());
    }
    if let Some((manager, asset)) = &state.pending {
        let admission = ADMISSION
            .get()
            .ok_or_else(|| "이 설치의 업데이트 소유권을 확인하지 못했습니다".to_owned())?;
        let mut admission = admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let gate = admission.begin_update(&asset.Version)?;
        let args = state
            .project_path
            .iter()
            .map(|path| path.as_os_str())
            .collect::<Vec<_>>();
        if let Err(error) = manager.wait_exit_then_apply_updates(asset, false, true, args) {
            let recovery = admission.cancel_update(gate);
            let summary = match recovery {
                Ok(()) => format!("업데이트 적용을 시작하지 못했습니다: {error}"),
                Err(recovery) => format!("업데이트 적용 및 소유권 복구 실패: {error}; {recovery}"),
            };
            state.status = Status::Failed(summary.clone());
            return Err(summary);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_waits_for_other_writers_and_ticket_blocks_old_version() {
        let root = std::env::temp_dir().join(format!(
            "nyatidraw-update-admission-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let mut first = Admission::open(root.clone(), "1.0.0".into()).unwrap();
        let second = Admission::open(root.clone(), "1.0.0".into()).unwrap();
        assert!(first.begin_update("2.0.0").is_err());
        assert!(!root.join(".nyatidraw-update-pending").exists());
        drop(second);
        let gate = first.begin_update("2.0.0").unwrap();
        drop(gate);
        drop(first);
        assert!(Admission::open(root.clone(), "1.0.0".into()).is_err());
        let upgraded = Admission::open(root.clone(), "2.0.0".into()).unwrap();
        assert!(!root.join(".nyatidraw-update-pending").exists());
        drop(upgraded);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn failed_update_handoff_restores_admission() {
        let root = std::env::temp_dir().join(format!(
            "nyatidraw-update-cancel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let mut first = Admission::open(root.clone(), "1.0.0".into()).unwrap();
        let gate = first.begin_update("2.0.0").unwrap();
        first.cancel_update(gate).unwrap();
        let second = Admission::open(root.clone(), "1.0.0".into()).unwrap();
        assert!(first.begin_update("2.0.0").is_err());
        drop(second);
        drop(first);
        std::fs::remove_dir_all(root).unwrap();
    }
}
