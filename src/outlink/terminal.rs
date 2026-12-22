use super::OutlinkServer;
use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub(crate) fn attach() {
    #[cfg(windows)]
    platform::attach();
}

pub(super) fn run(server: &OutlinkServer) -> Result<(), String> {
    INTERRUPTED.store(false, Ordering::Relaxed);
    let _interrupt = platform::Interrupt::install()?;
    let mut input = platform::InputMode::character_input()?;

    let qr = server.qr_text();
    {
        let mut output = io::stdout().lock();
        writeln!(output, "Outlink: {}", server.url())
            .and_then(|()| {
                writeln!(
                    output,
                    "Certificate: {}",
                    server.certificate_path().display()
                )
            })
            .and_then(|()| writeln!(output, "SHA-256: {}", server.certificate_sha256()))
            .and_then(|()| {
                writeln!(
                    output,
                    "Trust only this PC's NyatiDraw.cer, never share server.key."
                )
            })
            .and_then(|()| {
                writeln!(
                    output,
                    "iPad: Settings > General > About > Certificate Trust Settings."
                )
            })
            .and_then(|()| {
                writeln!(
                    output,
                    "Use the full private link above or scan the QR code."
                )
            })
            .and_then(|()| writeln!(output, "{qr}"))
            .and_then(|()| writeln!(output, "Press q or Ctrl+C to stop."))
            .and_then(|()| output.flush())
            .map_err(|error| error.to_string())?;
    }

    while !INTERRUPTED.load(Ordering::Relaxed) && !server.poll().finished {
        if input.quit_requested()? {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

#[cfg(unix)]
mod platform {
    use super::{INTERRUPTED, Ordering};
    use std::{io, mem::MaybeUninit};

    extern "C" fn interrupt(_: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    pub(super) struct Interrupt(libc::sighandler_t);

    impl Interrupt {
        pub(super) fn install() -> Result<Self, String> {
            // SAFETY: The handler uses only a lock-free atomic store.
            let handler =
                unsafe { libc::signal(libc::SIGINT, interrupt as *const () as libc::sighandler_t) };
            if handler == libc::SIG_ERR {
                return Err(io::Error::last_os_error().to_string());
            }
            Ok(Self(handler))
        }
    }

    impl Drop for Interrupt {
        fn drop(&mut self) {
            // SAFETY: Restore the handler originally installed for SIGINT.
            unsafe { libc::signal(libc::SIGINT, self.0) };
        }
    }

    pub(super) struct InputMode {
        original: Option<libc::termios>,
        input_open: bool,
    }

    impl InputMode {
        pub(super) fn character_input() -> Result<Self, String> {
            let stdin = libc::STDIN_FILENO;
            // SAFETY: stdin is a known file descriptor; tcgetattr initializes
            // the provided termios on success.
            unsafe {
                if libc::isatty(stdin) == 0 {
                    return Ok(Self {
                        original: None,
                        input_open: true,
                    });
                }
                let mut original = MaybeUninit::uninit();
                if libc::tcgetattr(stdin, original.as_mut_ptr()) != 0 {
                    return Err(io::Error::last_os_error().to_string());
                }
                let original = original.assume_init();
                let mut mode = original;
                mode.c_lflag &= !(libc::ICANON | libc::ECHO);
                mode.c_lflag |= libc::ISIG;
                mode.c_cc[libc::VINTR] = 3;
                mode.c_cc[libc::VMIN] = 1;
                mode.c_cc[libc::VTIME] = 0;
                if libc::tcsetattr(stdin, libc::TCSANOW, &raw const mode) != 0 {
                    return Err(io::Error::last_os_error().to_string());
                }
                Ok(Self {
                    original: Some(original),
                    input_open: true,
                })
            }
        }
    }

    impl InputMode {
        pub(super) fn quit_requested(&mut self) -> Result<bool, String> {
            if !self.input_open {
                return Ok(false);
            }
            let mut fd = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: The descriptor is borrowed and the read buffer has
            // storage for exactly the requested byte.
            unsafe {
                if libc::poll(&raw mut fd, 1, 0) < 0 {
                    let error = io::Error::last_os_error();
                    return if error.kind() == io::ErrorKind::Interrupted {
                        Ok(false)
                    } else {
                        Err(error.to_string())
                    };
                }
                if fd.revents & libc::POLLIN != 0 {
                    let mut bytes = [0_u8; 128];
                    let count = libc::read(fd.fd, bytes.as_mut_ptr().cast(), bytes.len());
                    if count > 0 {
                        let count = usize::try_from(count).unwrap_or(bytes.len());
                        return Ok(bytes[..count]
                            .iter()
                            .any(|byte| matches!(byte, b'q' | b'Q')));
                    }
                    if count < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
                    {
                        return Ok(false);
                    }
                    self.input_open = false;
                } else if fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                    self.input_open = false;
                }
                Ok(false)
            }
        }
    }

    impl Drop for InputMode {
        fn drop(&mut self) {
            if let Some(original) = self.original {
                // SAFETY: This mode was read from the same terminal.
                unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &raw const original) };
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::{INTERRUPTED, Ordering};
    use std::{
        io::{self, Read},
        thread,
    };
    use windows::{
        Win32::{
            Foundation::HANDLE,
            System::Console::{
                ATTACH_PARENT_PROCESS, AllocConsole, AttachConsole, CONSOLE_MODE, CTRL_BREAK_EVENT,
                CTRL_C_EVENT, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT,
                GetConsoleMode, GetConsoleProcessList, GetNumberOfConsoleInputEvents, GetStdHandle,
                INPUT_RECORD, KEY_EVENT, ReadConsoleInputW, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
                STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode, SetStdHandle,
            },
        },
        core::BOOL,
    };

    pub(super) fn attach() {
        // SAFETY: Standard handles returned by the OS are borrowed. Preserve
        // them across attachment so redirected streams remain usable.
        unsafe {
            if GetConsoleProcessList(&mut [0_u32]) != 0 {
                return;
            }
            let handles = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE].map(|kind| {
                (
                    kind,
                    GetStdHandle(kind)
                        .ok()
                        .filter(|handle| !handle.is_invalid()),
                )
            });
            if AttachConsole(ATTACH_PARENT_PROCESS).is_err()
                && handles[1].1.is_none()
                && handles[2].1.is_none()
            {
                let _ = AllocConsole();
            }
            for (kind, handle) in handles {
                if let Some(handle) = handle {
                    let _ = SetStdHandle(kind, handle);
                }
            }
        }
    }

    unsafe extern "system" fn interrupt(event: u32) -> BOOL {
        if event == CTRL_C_EVENT || event == CTRL_BREAK_EVENT {
            INTERRUPTED.store(true, Ordering::Relaxed);
            BOOL(1)
        } else {
            BOOL(0)
        }
    }

    pub(super) struct Interrupt;

    impl Interrupt {
        pub(super) fn install() -> Result<Self, String> {
            // SAFETY: The callback has the required ABI and static lifetime.
            unsafe { SetConsoleCtrlHandler(Some(interrupt), true) }
                .map_err(|error| error.to_string())?;
            Ok(Self)
        }
    }

    impl Drop for Interrupt {
        fn drop(&mut self) {
            // SAFETY: Unregister the callback installed above.
            let _ = unsafe { SetConsoleCtrlHandler(Some(interrupt), false) };
        }
    }

    pub(super) struct InputMode(Option<(HANDLE, CONSOLE_MODE)>);

    impl InputMode {
        pub(super) fn character_input() -> Result<Self, String> {
            // SAFETY: Borrow the OS-managed standard input handle. Console
            // mode queries fail for files and pipes, which need no changes.
            unsafe {
                let Ok(handle) = GetStdHandle(STD_INPUT_HANDLE) else {
                    return Ok(Self(None));
                };
                let mut original = CONSOLE_MODE(0);
                if GetConsoleMode(handle, &raw mut original).is_err() {
                    if !handle.is_invalid() {
                        Self::read_redirected_input()?;
                    }
                    return Ok(Self(None));
                }
                let mode = CONSOLE_MODE(
                    (original.0 & !(ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT).0)
                        | ENABLE_PROCESSED_INPUT.0,
                );
                SetConsoleMode(handle, mode).map_err(|error| error.to_string())?;
                Ok(Self(Some((handle, original))))
            }
        }

        fn read_redirected_input() -> Result<(), String> {
            // Only redirected stdin may block indefinitely; the CLI process
            // exits after run returns, so this reader never owns a terminal.
            let _reader = thread::Builder::new()
                .name("outlink-terminal-input".into())
                .spawn(|| {
                    for byte in io::stdin().lock().bytes() {
                        match byte {
                            Ok(b'q' | b'Q') => {
                                INTERRUPTED.store(true, Ordering::Relaxed);
                                break;
                            }
                            Ok(_) => {}
                            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                    }
                })
                .map_err(|error| error.to_string())?;
            Ok(())
        }

        pub(super) fn quit_requested(&mut self) -> Result<bool, String> {
            let Some((handle, _)) = self.0 else {
                return Ok(false);
            };
            // SAFETY: The console handle is valid for this input mode, and
            // only keyboard records are interpreted as KEY_EVENT_RECORD.
            unsafe {
                let mut available = 0;
                GetNumberOfConsoleInputEvents(handle, &raw mut available)
                    .map_err(|error| error.to_string())?;
                if available == 0 {
                    return Ok(false);
                }
                let mut events = [INPUT_RECORD::default(); 16];
                let mut read = 0;
                let count = usize::try_from(available)
                    .unwrap_or(events.len())
                    .min(events.len());
                ReadConsoleInputW(handle, &mut events[..count], &raw mut read)
                    .map_err(|error| error.to_string())?;
                Ok(events[..usize::try_from(read).unwrap_or(count)]
                    .iter()
                    .any(|record| {
                        if u32::from(record.EventType) != KEY_EVENT {
                            return false;
                        }
                        let key = record.Event.KeyEvent;
                        key.bKeyDown.as_bool()
                            && [u16::from(b'q'), u16::from(b'Q')].contains(&key.uChar.UnicodeChar)
                    }))
            }
        }
    }

    impl Drop for InputMode {
        fn drop(&mut self) {
            if let Some((handle, original)) = self.0 {
                // SAFETY: Restore the mode previously read from this handle.
                let _ = unsafe { SetConsoleMode(handle, original) };
            }
        }
    }
}
