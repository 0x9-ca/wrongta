//! Folders that Windows keeps in a place of its own choice.
//!
//! They come from the known folder API and never from environment variables:
//! this program can run elevated, and any program of the user can change the
//! variables it starts with.

use std::path::PathBuf;

/// Where people look for their files: the Documents folder, also when it was
/// moved to OneDrive or to another drive.
pub(crate) fn documents() -> Option<PathBuf> {
    #[cfg(windows)]
    return win::known(&windows_sys::Win32::UI::Shell::FOLDERID_Documents);
    #[cfg(not(windows))]
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The fonts installed for every user.
pub(crate) fn fonts() -> Option<PathBuf> {
    #[cfg(windows)]
    return win::known(&windows_sys::Win32::UI::Shell::FOLDERID_Fonts);
    #[cfg(not(windows))]
    None
}

#[cfg(windows)]
mod win {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use std::path::PathBuf;
    use std::ptr::null_mut;

    use windows_sys::core::{GUID, PWSTR};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DONT_VERIFY};

    pub(super) fn known(id: &GUID) -> Option<PathBuf> {
        let mut path: PWSTR = null_mut();
        // A folder on a network drive is not looked for here: that could take
        // long. Whoever uses the path finds out.
        // SAFETY: the GUID and the pointer that receives the path are valid
        // for the call.
        let result =
            unsafe { SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY as u32, null_mut(), &mut path) };
        let folder = (result >= 0 && !path.is_null()).then(|| {
            // SAFETY: on success the path is a NUL-terminated string.
            let units = unsafe {
                let len = (0..).take_while(|&i| *path.add(i) != 0).count();
                std::slice::from_raw_parts(path, len)
            };
            PathBuf::from(OsString::from_wide(units))
        });
        // SAFETY: the shell allocated the string, or it is null, which is
        // allowed. It is freed once.
        unsafe { CoTaskMemFree(path.cast()) };
        folder.filter(|folder| folder.is_absolute())
    }
}
