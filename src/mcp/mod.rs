//! One stdio connection is bound to one caller-selected desktop document.

mod session;
mod tools;
mod transport;

use crate::live_ink::LiveInkBridge;
use serde_json::{Value, json};
use session::Session;
use std::{
    env::ArgsOs,
    path::{Path, PathBuf},
    sync::OnceLock,
};

const USAGE: &str = "nyatidraw mcp <file.ntdr | file.png> [--show | --read-only] [--asset image.png]...\n\
    Serve a single desktop drawing over stdin/stdout. A new .ntdr may be created.\n\
    --show opens the same document in a window. --read-only works on an isolated copy.\n\
    Existing companion .ntdr takes priority over the PNG.\n\
    --asset registers a read-only PNG slot for read_image and place_image.";

#[derive(Default)]
struct Config {
    path: PathBuf,
    visible: bool,
    assets: Vec<PathBuf>,
    read_only: bool,
}
static CONFIG: OnceLock<Config> = OnceLock::new();

pub(crate) fn enabled() -> bool {
    CONFIG.get().is_some()
}
pub(crate) fn project_path() -> Option<&'static Path> {
    CONFIG.get().map(|c| c.path.as_path())
}

pub(super) fn assets() -> &'static [PathBuf] {
    CONFIG.get().map_or(&[], |config| &config.assets)
}

fn parse(mut args: ArgsOs) -> Result<Config, String> {
    let mut config = Config::default();
    while let Some(arg) = args.next() {
        if arg == "--show" {
            config.visible = true;
        } else if arg == "--asset" {
            let value = args.next().ok_or(USAGE)?;
            let path = std::path::absolute(PathBuf::from(value)).map_err(|e| e.to_string())?;
            if config.assets.len() >= 32
                || !path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            {
                return Err("Up to 32 named PNG assets are supported.".into());
            }
            config.assets.push(path);
        } else if arg == "--read-only" {
            config.read_only = true;
        } else if config.path.as_os_str().is_empty() && !arg.to_string_lossy().starts_with('-') {
            config.path = std::path::absolute(PathBuf::from(arg)).map_err(|e| e.to_string())?;
        } else {
            return Err(USAGE.into());
        }
    }
    if config.visible && config.read_only {
        return Err(USAGE.into());
    }
    let ext = config
        .path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "ntdr" | "png") {
        return Err(USAGE.into());
    }
    if ext == "png" && !config.path.is_file() {
        return Err("The source PNG must exist.".into());
    }
    if (config.read_only && !config.path.is_file()) || config.path.is_dir() {
        return Err("Expected an existing drawing file.".into());
    }
    Ok(config)
}

fn snapshot(config: &mut Config) -> Result<tempfile::TempDir, String> {
    let directory = tempfile::Builder::new()
        .prefix("nyatidraw-read-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let mut source = config.path.clone();
    if source
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
    {
        let paired = source.with_extension("ntdr");
        if paired.try_exists().map_err(|e| e.to_string())? {
            source = paired;
        }
    }
    let ntdr = source
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("ntdr"));
    let copy = directory.path().join(if ntdr {
        "snapshot.ntdr"
    } else {
        "snapshot.png"
    });
    let _reader = if ntdr {
        Some(
            nyatidraw_project_redb::ProjectDb::open_read_only(&source)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let mut input = std::fs::File::open(&source).map_err(|e| e.to_string())?;
    let mut output = std::fs::File::create_new(&copy).map_err(|e| e.to_string())?;
    std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
    config.path = copy;
    Ok(directory)
}

pub(crate) fn run(args: ArgsOs) -> Result<(), String> {
    if std::env::args_os()
        .nth(2)
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        crate::outlink::terminal::attach();
        println!("{USAGE}");
        return Ok(());
    }
    let mut config = parse(args)?;
    let _scratch = config
        .read_only
        .then(|| snapshot(&mut config))
        .transpose()?;
    let visible = config.visible;
    let read_only = config.read_only;
    CONFIG
        .set(config)
        .map_err(|_| "MCP session already started")?;
    crate::elapsed_since_launch();
    if visible {
        crate::gpui_host::launch()
    } else {
        transport::serve(Session::headless(read_only))
    }
}

pub(crate) fn start_visible_session(ink: &LiveInkBridge) {
    if !CONFIG.get().is_some_and(|c| c.visible) {
        return;
    }
    let ink = ink.clone();
    let epoch = ink.project_epoch();
    std::thread::Builder::new()
        .name("nyatidraw-mcp".into())
        .spawn(move || {
            if let Err(error) = transport::serve(Session::live(ink, epoch)) {
                eprintln!("NyatiDraw MCP: {error}");
            }
        })
        .expect("MCP stdio thread");
}
