//! Console output for a GUI-subsystem program.
//!
//! Windows gives a GUI program (PE subsystem 2) no console. `--help`,
//! `--self-check` and the error lines still use `println!`/`eprintln!`, so
//! before printing, [`attach_parent`] attaches to the console of the program
//! that started this one, when there is one. Output that is already
//! redirected to a file or a pipe (CI, `| Out-Host`) is left as it is.
//! Started from Explorer or a shortcut there is no parent console: nothing is
//! attached and nothing is printed.

/// Attach to the parent's console once, if output is not redirected.
pub fn attach_parent() {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(win::attach_parent);
    }
}

#[cfg(windows)]
mod win {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileType, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        FILE_TYPE_PIPE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, SetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_HANDLE, STD_OUTPUT_HANDLE,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    /// A standard handle that already goes to a file or a pipe.
    fn redirected(id: STD_HANDLE) -> bool {
        // SAFETY: GetStdHandle and GetFileType only read the handle value.
        unsafe {
            let handle: HANDLE = GetStdHandle(id);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return false;
            }
            matches!(GetFileType(handle), FILE_TYPE_DISK | FILE_TYPE_PIPE)
        }
    }

    pub(super) fn attach_parent() {
        let out = redirected(STD_OUTPUT_HANDLE);
        let err = redirected(STD_ERROR_HANDLE);
        if out && err {
            return;
        }
        // SAFETY: plain Win32 calls with constant arguments. The CONOUT$
        // handle stays open for the life of the process, as the standard
        // handles it becomes.
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                // No parent console (Explorer, a shortcut): nothing to print to.
                return;
            }
            let console = CreateFileW(
                windows_sys::core::w!("CONOUT$"),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if console.is_null() || console == INVALID_HANDLE_VALUE {
                return;
            }
            if !out {
                SetStdHandle(STD_OUTPUT_HANDLE, console);
            }
            if !err {
                SetStdHandle(STD_ERROR_HANDLE, console);
            }
        }
    }
}
