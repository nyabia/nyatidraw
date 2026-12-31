mod storage;
pub(crate) mod terminal;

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
const USAGE: &str = "nyatidraw outlink <file.png | file.ntdr> [--no-project] [--port <number>]";

fn parse_port(text: &str) -> Result<u16, String> {
    text.parse::<std::num::NonZeroU16>()
        .map(std::num::NonZeroU16::get)
        .map_err(|_| "포트는 1부터 65535 사이의 정수여야 합니다.".to_owned())
}

pub(crate) fn cli(mut args: impl Iterator<Item = std::ffi::OsString>) -> Result<(), String> {
    let mut no_project = false;
    let mut path = None;
    let mut port = None;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!(
                "{USAGE}\nDefault TCP port: {}. --port applies only to this session.",
                nyatidraw_outlink::DEFAULT_PORT
            );
            return Ok(());
        }
        let option = arg.to_str().unwrap_or_default();
        if option == "--no-project" && !no_project {
            no_project = true;
        } else if option == "--port" && port.is_none() {
            port = Some(parse_port(
                args.next().ok_or(USAGE)?.to_str().ok_or(USAGE)?,
            )?);
        } else if let Some(value) = option.strip_prefix("--port=")
            && port.is_none()
        {
            port = Some(parse_port(value)?);
        } else if option.starts_with('-') || path.replace(PathBuf::from(arg)).is_some() {
            return Err(USAGE.into());
        }
    }
    let path = std::path::absolute(path.ok_or(USAGE)?).map_err(|e| e.to_string())?;
    let destination = Destination::for_cli(path, no_project)?;
    let source = Source::new(destination)?;
    let mut server = source.listen(port.unwrap_or_else(|| source.saved_port()))?;
    let result = terminal::run(&server);
    server.shutdown();
    result?;
    let status = server.poll();
    if let Some(error) = status.error {
        return Err(error);
    }
    if let Some(error) = source.target.lock().unwrap().warning.take() {
        return Err(error);
    }
    if let Some(saved) = status.latest {
        println!("Saved revision {}", saved.sequence);
    } else {
        println!("No changes received.");
    }
    Ok(())
}

struct Source {
    root: PathBuf,
    project: Arc<Vec<u8>>,
    png: Arc<Vec<u8>>,
    target: Arc<Mutex<Destination>>,
}

impl Source {
    fn new(target: Destination) -> Result<Self, String> {
        let root = crate::layout_store::application_data()
            .ok_or("앱 데이터 폴더가 없습니다.")?
            .join("NyatiDraw/Outlink");
        let (project, png) = target.initial()?;
        Ok(Self {
            root,
            project: Arc::new(project),
            png: Arc::new(png),
            target: Arc::new(Mutex::new(target)),
        })
    }

    fn saved_port(&self) -> u16 {
        std::fs::read_to_string(self.root.join("port"))
            .ok()
            .and_then(|value| parse_port(value.trim()).ok())
            .unwrap_or(nyatidraw_outlink::DEFAULT_PORT)
    }

    fn remember_port(&self, port: u16) -> Option<String> {
        crate::layout_store::replace(&self.root.join("port"), port.to_string().as_bytes())
            .err()
            .map(|error| format!("포트는 바뀌었지만 설정을 저장하지 못했습니다. {error}"))
    }

    fn listen(&self, port: u16) -> Result<OutlinkServer, String> {
        let target = self.target.clone();
        OutlinkServer::start_on(
            &self.root,
            port,
            self.project.clone(),
            self.png.clone(),
            ASSETS,
            move |drawing| target.lock().unwrap().accept(drawing),
        )
    }
}

pub(crate) enum Transfer {
    SaveAs(PathBuf),
    #[cfg(any(target_os = "ios", all(test, feature = "save-probe")))]
    Switch {
        path: PathBuf,
        new_canvas: Option<nyatidraw_api::CanvasSpec>,
    },
    Outlink(Arc<Link>),
}

#[derive(Default)]
pub(crate) struct Link {
    stop: AtomicBool,
    view: Mutex<OutlinkView>,
    requested: Mutex<Option<u16>>,
}

impl Link {
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub(crate) fn change_port(&self, port: u16) {
        *self.requested.lock().unwrap() = Some(port);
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
        let source = Source::new(Destination::desktop(path, export, owner))?;
        let mut port = source.saved_port();
        let mut server: Option<OutlinkServer> = None;
        let mut warning = None;
        let mut last = None;
        let mut listen = Some(port);
        while !self.stop.load(Ordering::Acquire)
            && !interrupted.load(Ordering::Acquire)
            && !ink.is_closing()
        {
            if let Some(requested) = listen.take() {
                match source.listen(requested) {
                    Ok(next)
                        if server
                            .as_mut()
                            .is_none_or(OutlinkServer::retire_if_unpaired) =>
                    {
                        server = Some(next);
                        warning = (source.saved_port() != requested)
                            .then(|| source.remember_port(requested))
                            .flatten();
                        port = requested;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        if server.is_none() {
                            port = requested;
                        }
                        warning = Some(error);
                    }
                }
                last = None;
            }
            let status = server.as_ref().map_or_default(OutlinkServer::poll);
            if status.finished {
                break;
            }
            let revision = status.latest.as_ref().map_or(0, |s| s.sequence);
            let key = (status.connected, revision, status.error.clone());
            if last.as_ref() != Some(&key) {
                let mut state = OutlinkView {
                    port,
                    connected: status.connected,
                    revision,
                    warning: status
                        .error
                        .or_else(|| source.target.lock().unwrap().warning.clone())
                        .or_else(|| warning.clone().filter(|_| !status.connected)),
                    ..OutlinkView::default()
                };
                if let Some(server) = &server {
                    let bytes = if status.connected {
                        status
                            .latest
                            .as_ref()
                            .map_or(source.png.as_slice(), |s| s.png.as_slice())
                    } else {
                        server.url().clone_into(&mut state.url);
                        server.origin().clone_into(&mut state.origin);
                        state.certificate_path = server.certificate_path().display().to_string();
                        server
                            .certificate_sha256()
                            .clone_into(&mut state.fingerprint);
                        server.qr_png()
                    };
                    state.image = (!bytes.is_empty())
                        .then(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes.to_vec())));
                }
                *self.view.lock().unwrap() = state;
                last = Some(key);
                ink.notify_ui();
            }
            std::thread::sleep(Duration::from_millis(125));
            if !status.connected
                && let Some(requested) = self.requested.lock().unwrap().take()
            {
                if requested == port && server.is_some() {
                    warning = source.remember_port(port);
                    last = None;
                } else {
                    listen = Some(requested);
                }
            }
        }
        if let Some(server) = &mut server {
            server.shutdown();
        }
        let mut destination = source.target.lock().unwrap();
        let owner = destination.owner.take().expect("desktop owns project");
        let warning = server
            .and_then(|server| server.poll().error)
            .or_else(|| destination.warning.take());
        Ok((owner, warning))
    }
}
