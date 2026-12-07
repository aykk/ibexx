//! Ctrl-C, or another program asking this one to end (a plain `kill` or
//! `timeout`), while a climb runs. Without this the program died where it
//! stood and the folder kept the attempt that was half made. The first such
//! request asks the climb to stop after the step under way and to put the
//! best version back; a second ends the program at once.
//!
//! Done with the C library's own `signal` on Linux and macOS and the
//! console's own handler on Windows, so it needs no crate of its own.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

static ASKED: LazyLock<Arc<AtomicBool>> = LazyLock::new(|| Arc::new(AtomicBool::new(false)));

/// Set once the person or another program asked this one to end. The same
/// flag an agent and its tools watch, so a model call or a command under
/// way ends as well.
pub fn flag() -> Arc<AtomicBool> {
    ASKED.clone()
}

/// Whether an end was asked for.
pub fn asked() -> bool {
    ASKED.load(Ordering::SeqCst)
}

/// Take Ctrl-C and the request to end from here on, in place of dying at once.
pub fn install() {
    // made before a handler can run: the handler only reads it
    LazyLock::force(&ASKED);
    imp::install();
}

#[cfg(unix)]
mod imp {
    use super::ASKED;
    use std::sync::atomic::Ordering;

    // the same numbers on Linux and macOS
    const SIGHUP: i32 = 1;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
        fn _exit(status: i32) -> !;
    }

    extern "C" fn on_signal(_: i32) {
        // only what is safe inside a handler: one atomic, and _exit
        if ASKED.swap(true, Ordering::SeqCst) {
            unsafe { _exit(130) }
        }
    }

    pub fn install() {
        for number in [SIGINT, SIGTERM, SIGHUP] {
            unsafe {
                signal(number, on_signal as extern "C" fn(i32) as usize);
            }
        }
    }
}

#[cfg(windows)]
mod imp {
    use super::ASKED;
    use std::sync::atomic::Ordering;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn on_event(_: u32) -> i32 {
        // a second press goes on to the system's own handler, which ends the program
        i32::from(!ASKED.swap(true, Ordering::SeqCst))
    }

    pub fn install() {
        unsafe {
            SetConsoleCtrlHandler(Some(on_event), 1);
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub fn install() {}
}
