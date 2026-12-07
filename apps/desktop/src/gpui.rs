#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod artwork_clipboard;
#[cfg(windows)]
mod desktop_canvas;
#[cfg(windows)]
mod edit_gesture;
#[cfg(windows)]
mod edit_worker;
#[cfg(windows)]
mod file_associations;
#[cfg(windows)]
mod gpui_host;
#[cfg(windows)]
mod image_import;
#[cfg(windows)]
mod input_preferences;
#[cfg(windows)]
mod layout_store;
#[cfg(windows)]
mod live_ink;
#[cfg(windows)]
mod native_canvas;
#[cfg(windows)]
mod palette_preferences;
#[cfg(windows)]
mod performance;
#[cfg(windows)]
mod performance_probe;
#[cfg(windows)]
mod performance_workload;
#[cfg(windows)]
mod pressure_preferences;
#[cfg(windows)]
mod preview;
#[cfg(windows)]
mod recent_projects;
#[cfg(windows)]
mod render_host;
#[cfg(windows)]
mod save_as;
#[cfg(windows)]
mod scaled_export;
#[cfg(windows)]
mod sketchbook;
#[cfg(windows)]
mod sprite_export;
#[cfg(windows)]
mod transform_gesture;
#[cfg(windows)]
mod transform_worker;
#[cfg(windows)]
mod updates;
#[cfg(windows)]
mod workspace_appearance;

#[cfg(windows)]
pub(crate) fn elapsed_since_launch() -> u128 {
    use std::{sync::OnceLock, time::Instant};
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis()
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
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

#[cfg(not(windows))]
fn main() {
    eprintln!("The native NyatiDraw editor requires Windows.");
    std::process::exit(1);
}
