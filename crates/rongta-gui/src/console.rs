//! Console output for a GUI-subsystem program.
//!
//! Windows gives a GUI program (PE subsystem 2) no console. `--help`,
//! `--self-check` and the error lines still use `println!`/`eprintln!`, so
//! before printing, [`attach_parent`] attaches to the console of the program
//! that started this one, when there is one. Output that is already
//! redirected to a file or a pipe (CI, `| Out-Host`) is left as it is.
//! Started from Explorer or a shortcut there is no parent console: nothing is
//! attached and nothing is printed. [`message_box`] is for errors then.

/// Attach to the parent's console once, if output is not redirected. True
/// when lines on stderr can be read somewhere.
pub fn attach_parent() -> bool {
    #[cfg(windows)]
    {
        static VISIBLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *VISIBLE.get_or_init(win::attach_parent)
    }
    #[cfg(not(windows))]
    true
}

/// Show `text` in a message box and wait until it is closed.
#[cfg_attr(not(windows), allow(unused_variables))]
pub fn message_box(title: &str, text: &str) {
    #[cfg(windows)]
    win::message_box(title, text);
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
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    /// A standard handle that already goes to a file or a pipe.
    fn redirected(id: STD_HANDLE) -> Option<HANDLE> {
        // SAFETY: GetStdHandle and GetFileType only read the handle value.
        unsafe {
            let handle: HANDLE = GetStdHandle(id);
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return None;
            }
            matches!(GetFileType(handle), FILE_TYPE_DISK | FILE_TYPE_PIPE).then_some(handle)
        }
    }

    pub(super) fn message_box(title: &str, text: &str) {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (title, text) = (wide(title), wide(text));
        // SAFETY: both strings end with a zero and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }

    pub(super) fn attach_parent() -> bool {
        let out = redirected(STD_OUTPUT_HANDLE);
        let err = redirected(STD_ERROR_HANDLE);
        if out.is_some() && err.is_some() {
            return true;
        }
        // SAFETY: plain Win32 calls with constant arguments. The CONOUT$
        // handle stays open for the life of the process, as the standard
        // handles it becomes.
        unsafe {
            if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
                // No parent console (Explorer, a shortcut): nothing to print to.
                return err.is_some();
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
            let opened = !console.is_null() && console != INVALID_HANDLE_VALUE;
            // AttachConsole can replace all standard handles, also one that
            // goes to a file.
            for (id, before) in [(STD_OUTPUT_HANDLE, out), (STD_ERROR_HANDLE, err)] {
                if let Some(handle) = before.or(opened.then_some(console)) {
                    SetStdHandle(id, handle);
                }
            }
            opened || err.is_some()
        }
    }
}
