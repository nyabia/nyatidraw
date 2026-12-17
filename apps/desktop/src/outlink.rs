mod storage;
mod terminal;

use crate::live_ink::LiveInkBridge;
use gpui_kit::{Image, ImageFormat};
use nyatidraw_editor_gpui::OutlinkView;
use nyatidraw_outlink::OutlinkServer;
use nyatidraw_project_redb::LockedProjectFile;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use storage::Destination;

const ASSETS: nyatidraw_outlink::Assets = include!(concat!(env!("OUT_DIR"), "/editor_assets.rs"));
const USAGE: &str = "nyatidraw outlink <file.png | file.ntdr> [--no-project]";

pub(crate) fn command_line() -> Option<Result<(), String>> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next()?;
    let name = command.to_str()?;
    if name == "outlink" {
        terminal::attach();
        return Some(cli(args));
    }
    if !nyatidraw_cli::handles(name) {
        return None;
    }
    terminal::attach();
    if matches!(name, "--help" | "-h" | "help") {
        println!("{USAGE}");
    }
    Some(nyatidraw_cli::run())
}

fn cli(args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let mut no_project = false;
    let mut path = None;
    for arg in args {
        if arg == "--help" || arg == "-h" {
            println!("{USAGE}");
            return Ok(());
        }
        if arg == "--no-project" && !no_project {
            no_project = true;
        } else if arg.to_string_lossy().starts_with('-')
            || path.replace(PathBuf::from(arg)).is_some()
        {
            return Err(USAGE.into());
        }
    }
    let path = std::path::absolute(path.ok_or(USAGE)?).map_err(|e| e.to_string())?;
    let destination = Destination::for_cli(path, no_project)?;
    let (mut server, target, _) = serve(destination)?;
    let result = terminal::run(&server);
    server.shutdown();
    result?;
    let status = server.poll();
    if let Some(error) = status.error {
        return Err(error);
    }
    if let Some(error) = target.lock().unwrap().warning.take() {
        return Err(error);
    }
    if let Some(saved) = status.latest {
        println!("Saved revision {}", saved.sequence);
    } else {
        println!("No changes received.");
    }
    Ok(())
}

type Running = (OutlinkServer, Arc<Mutex<Destination>>, Vec<u8>);
fn serve(target: Destination) -> Result<Running, String> {
    if ASSETS.is_empty() {
        return Err("내장 웹 편집기가 없습니다. 웹 빌드 후 데스크톱을 다시 빌드하세요.".into());
    }
    let root = crate::layout_store::application_data()
        .ok_or("앱 데이터 폴더가 없습니다.")?
        .join("NyatiDraw/Outlink");
    let (ntdr, png) = target.initial()?;
    let destination = Arc::new(Mutex::new(target));
    let sink = destination.clone();
    let server =
        OutlinkServer::start_with_sink(&root, ntdr, png.clone(), ASSETS, move |drawing| {
            sink.lock().unwrap().accept(drawing)
        })?;
    Ok((server, destination, png))
}

pub(crate) enum Transfer {
    SaveAs(PathBuf),
    Outlink(Arc<Link>),
}

#[derive(Default)]
pub(crate) struct Link {
    stop: AtomicBool,
    view: Mutex<OutlinkView>,
}

impl Link {
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub(crate) fn view(&self) -> OutlinkView {
        self.view.lock().unwrap().clone()
    }

    pub(crate) fn host(
        &self,
        path: PathBuf,
        export: Option<PathBuf>,
        owner: Arc<LockedProjectFile>,
        ink: &LiveInkBridge,
        interrupted: &AtomicBool,
    ) -> Result<(Arc<LockedProjectFile>, Option<String>), String> {
        let (mut server, target, initial) = serve(Destination::desktop(path, export, owner))?;
        let mut last = None;
        while !self.stop.load(Ordering::Acquire)
            && !interrupted.load(Ordering::Acquire)
            && !ink.is_closing()
        {
            let status = server.poll();
            if status.finished {
                break;
            }
            let revision = status.latest.as_ref().map_or(0, |s| s.sequence);
            let key = (status.connected, revision, status.error.clone());
            if last.as_ref() != Some(&key) {
                let bytes = if status.connected {
                    status
                        .latest
                        .as_ref()
                        .map_or(initial.as_slice(), |s| s.png.as_slice())
                } else {
                    server.qr_png()
                };
                *self.view.lock().unwrap() = OutlinkView {
                    url: server.url().to_owned(),
                    connected: status.connected,
                    revision,
                    image: (!bytes.is_empty())
                        .then(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec()))),
                    warning: status
                        .error
                        .or_else(|| target.lock().unwrap().warning.clone()),
                };
                last = Some(key);
                ink.notify_ui();
            }
            std::thread::sleep(Duration::from_millis(125));
        }
        server.shutdown();
        let mut destination = target.lock().unwrap();
        let owner = destination.owner.take().expect("desktop owns project");
        let warning = server.poll().error.or_else(|| destination.warning.take());
        Ok((owner, warning))
    }
}
