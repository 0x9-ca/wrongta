//! Keep Ctrl+C from ending the process while the installer changes Windows.
//!
//! The installer can stop the Print Spooler and must start it again, so its
//! clean-up has to run. Windows gives a closed console only a few seconds, and
//! End task, a crash or a power loss cannot be held back at all.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use windows_sys::core::BOOL;
use windows_sys::Win32::System::Console::{
    SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_C_EVENT,
};

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

/// Windows calls this on a thread of its own.
unsafe extern "system" fn handler(event: u32) -> BOOL {
    if ACTIVE.load(Ordering::SeqCst) == 0 {
        return 0;
    }
    if matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT) {
        // A failed write must not panic across the system boundary.
        let _ = writeln!(
            std::io::stderr(),
            "Wrongta is changing the Windows printers and cannot stop now. Wait until it has finished."
        );
        return 1;
    }
    // The console is closing: Windows ends the process when this returns.
    while ACTIVE.load(Ordering::SeqCst) != 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    0
}

/// Holds back Ctrl+C, Ctrl+Break and a closing console until it is dropped.
pub(crate) struct Guard(());

impl Guard {
    pub(crate) fn new() -> Self {
        ACTIVE.fetch_add(1, Ordering::SeqCst);
        // SAFETY: the handler is a static function. A failure keeps the
        // default behaviour.
        unsafe { SetConsoleCtrlHandler(Some(handler), 1) };
        Guard(())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // Decrement ACTIVE first in case removal waits for the closing handler to return.
        ACTIVE.fetch_sub(1, Ordering::SeqCst);
        // SAFETY: removes one registration of the same handler.
        unsafe { SetConsoleCtrlHandler(Some(handler), 0) };
    }
}
