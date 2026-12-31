#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

// MCP reserves stdout for framed JSON-RPC. Existing diagnostic CLI probes use stdout.
macro_rules! println {
    ($($arg:tt)*)=>{{
        if !crate::mcp::enabled() { ::std::println!($($arg)*); }
    }};
}

mod artwork_clipboard;
mod cli;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "ios"))]
#[path = "portable_canvas.rs"]
mod desktop_canvas;
#[cfg(windows)]
mod desktop_canvas;
mod edit_gesture;
mod edit_worker;
#[cfg(windows)]
mod file_associations;
mod gpui_host;
mod image_import;
mod input_preferences;
mod layout_store;
mod live_ink;
mod mcp;
mod native_canvas;
mod outlink;
mod palette_preferences;
mod performance;
mod performance_probe;
mod performance_workload;
mod picker_overlay;
mod pressure_preferences;
mod preview;
mod recent_projects;
#[cfg(windows)]
mod render_host;
mod save_as;
mod scaled_export;
mod sketchbook;
mod sprite_export;
mod texture_presenter;
mod transform_gesture;
mod transform_worker;
#[cfg(windows)]
mod updates;
mod workspace_appearance;

#[cfg(any(windows, target_os = "linux", target_os = "macos", target_os = "ios"))]
pub(crate) fn elapsed_since_launch() -> u128 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    if let Some(result) = cli::dispatch() {
        return match result {
            Ok(()) => std::process::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("NyatiDraw: {error}");
                std::process::ExitCode::FAILURE
            }
        };
    }
    velopack::VelopackApp::build()
        .on_after_install_fast_callback(|_| file_associations::register())
        .on_after_update_fast_callback(|_| file_associations::register())
        .on_before_uninstall_fast_callback(|_| file_associations::unregister())
        .set_auto_apply_on_startup(false)
        .run();
    elapsed_since_launch();
    match updates::admit().and_then(|()| gpui_host::launch()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(reason) => {
            use windows::{
                Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MessageBoxW},
                core::{PCWSTR, w},
            };

            eprintln!("NyatiDraw: {reason}");
            let message: Vec<u16> = reason.encode_utf16().chain(Some(0)).collect();
            // SAFETY: both strings are null-terminated and live throughout the call.
            unsafe {
                MessageBoxW(
                    None,
                    PCWSTR(message.as_ptr()),
                    w!("NyatiDraw"),
                    MB_ICONERROR,
                )
            };
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "ios"))]
fn main() -> Result<(), String> {
    if let Some(result) = cli::dispatch() {
        return result;
    }
    elapsed_since_launch();
    gpui_host::launch()
}
