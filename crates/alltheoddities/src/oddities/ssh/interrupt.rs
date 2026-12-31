//! Keeps `odd` alive after Ctrl+C, while it has a file to delete.

use std::sync::Mutex;

/// While this value exists, Ctrl+C ends the command that `odd` runs, and not
/// `odd`. The command is in the same terminal, so it gets the signal too.
pub struct Hold(());

/// The number of values of [`Hold`], and what was there before the first one.
static HELD: Mutex<(usize, Option<os::Old>)> = Mutex::new((0, None));

impl Hold {
    pub fn start() -> Hold {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        if held.0 == 0 {
            held.1 = Some(os::catch());
        }
        held.0 += 1;
        Hold(())
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.0 -= 1;
        if held.0 == 0
            && let Some(old) = held.1.take()
        {
            os::put_back(old);
        }
    }
}

#[cfg(unix)]
mod os {
    const SIGNALS: [libc::c_int; 2] = [libc::SIGINT, libc::SIGHUP];
    pub type Old = [libc::sighandler_t; 2];

    extern "C" fn nothing(_: libc::c_int) {}

    /// Catches the signals. A caught signal gets its default action back in a
    /// new program, and an ignored one stays ignored. So odd does not use
    /// `SIG_IGN`, and it keeps the `SIG_IGN` that `nohup` sets.
    #[allow(unsafe_code)]
    pub fn catch() -> Old {
        let handler = nothing as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: the handler does nothing, so it is safe in a signal.
        SIGNALS.map(|signal| unsafe {
            let old = libc::signal(signal, handler);
            if old == libc::SIG_IGN {
                libc::signal(signal, old);
            }
            old
        })
    }

    #[allow(unsafe_code)]
    pub fn put_back(old: Old) {
        for (signal, old) in SIGNALS.into_iter().zip(old) {
            if old != libc::SIG_ERR {
                // SAFETY: the value came from `signal` for the same signal.
                unsafe { libc::signal(signal, old) };
            }
        }
    }
}

#[cfg(windows)]
mod os {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    use windows_sys::core::BOOL;

    /// Windows needs nothing to put the handler away.
    pub struct Old;

    /// Says that the event needs no other handler.
    extern "system" fn nothing(_: u32) -> BOOL {
        1
    }

    #[allow(unsafe_code)]
    pub fn catch() -> Old {
        // SAFETY: the handler does nothing, and it exists as long as odd runs.
        unsafe { SetConsoleCtrlHandler(Some(nothing), 1) };
        Old
    }

    #[allow(unsafe_code)]
    pub fn put_back(_: Old) {
        // SAFETY: as in `catch`.
        unsafe { SetConsoleCtrlHandler(Some(nothing), 0) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    #[allow(unsafe_code)]
    fn odd_goes_on_after_a_signal() {
        let _first = super::Hold::start();
        drop(super::Hold::start());
        // SAFETY: the signal goes to this thread, and the handler does nothing.
        unsafe {
            libc::raise(libc::SIGINT);
            libc::raise(libc::SIGHUP);
        }
    }
}
