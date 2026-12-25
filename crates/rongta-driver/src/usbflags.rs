//! Windows' per-model `IgnoreHWSerNum` USB flag (see [`crate::serials`]).
//!
//! Only for a USB ID that [`rongta_usb::usb_ids::is_automatic`] accepts,
//! and only after the user agreed. Setting it needs administrator rights.
//! When Windows applies it (next enumeration of the device, a replug or a
//! restart) is not documented by Microsoft and was not tested.

use std::io;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_BINARY,
    REG_OPTION_NON_VOLATILE,
};

use crate::serials::{usbflags_subkey, IGNORE_SERIAL_VALUE, USBFLAGS_KEY};
use crate::wide::to_wide;

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: opened by us, closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn key_path(vid: u16, pid: u16, revision: u16) -> io::Result<Vec<u16>> {
    let sub = usbflags_subkey(vid, pid, revision).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{vid:04X}:{pid:04X} is not a printer ID this tool may flag"),
        )
    })?;
    Ok(to_wide(&format!(r"{USBFLAGS_KEY}\{sub}")))
}

fn open(vid: u16, pid: u16, revision: u16, access: u32) -> io::Result<Option<Key>> {
    let path = key_path(vid, pid, revision)?;
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path, valid out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, access, &mut key) };
    match rc {
        ERROR_SUCCESS => Ok(Some(Key(key))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        code => Err(os_error(code)),
    }
}

/// Every model (VID, PID, revision) of an automatically handled USB ID that
/// has a key under [`USBFLAGS_KEY`], read from the registry, so no printer
/// needs to be connected. Other sub keys are ignored.
pub fn flag_keys() -> io::Result<Vec<(u16, u16, u16)>> {
    use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;
    use windows_sys::Win32::System::Registry::RegEnumKeyExW;
    let path = to_wide(USBFLAGS_KEY);
    let mut parent: HKEY = null_mut();
    // SAFETY: NUL-terminated path, valid out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut parent) };
    match rc {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(Vec::new()),
        code => return Err(os_error(code)),
    }
    let parent = Key(parent);
    let mut found = Vec::new();
    // Bounded: a model key name is 12 characters, longer names are skipped.
    for index in 0..65_536u32 {
        let mut name = [0u16; 256];
        let mut len = name.len() as u32;
        // SAFETY: open key, `name` writable for `len` characters.
        let rc = unsafe {
            RegEnumKeyExW(
                parent.0,
                index,
                name.as_mut_ptr(),
                &mut len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match rc {
            ERROR_SUCCESS => {
                let name = String::from_utf16_lossy(&name[..(len as usize).min(name.len())]);
                if let Some(model) = crate::serials::parse_usbflags_subkey(&name) {
                    found.push(model);
                }
            }
            ERROR_NO_MORE_ITEMS => break,
            code => return Err(os_error(code)),
        }
    }
    Ok(found)
}

/// True when `IgnoreHWSerNum` is set to 01 for this model.
pub fn ignore_serial_is_set(vid: u16, pid: u16, revision: u16) -> io::Result<bool> {
    let Some(key) = open(vid, pid, revision, KEY_READ)? else {
        return Ok(false);
    };
    let name = to_wide(IGNORE_SERIAL_VALUE);
    let mut ty = 0u32;
    let mut data = [0u8; 4];
    let mut len = data.len() as u32;
    // SAFETY: open key, NUL-terminated name, `data` writable for `len` bytes.
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            null(),
            &mut ty,
            data.as_mut_ptr(),
            &mut len,
        )
    };
    match rc {
        ERROR_SUCCESS => Ok(ty == REG_BINARY && len >= 1 && data[0] == 1),
        ERROR_FILE_NOT_FOUND => Ok(false),
        code => Err(os_error(code)),
    }
}

/// Set `IgnoreHWSerNum` = 01 (REG_BINARY) for this model. Call only after
/// the user agreed.
pub fn set_ignore_serial(vid: u16, pid: u16, revision: u16) -> io::Result<()> {
    let path = key_path(vid, pid, revision)?;
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    // SAFETY: NUL-terminated path, default security, valid out pointers.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            null(),
            &mut key,
            &mut disposition,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(os_error(rc));
    }
    let key = Key(key);
    let name = to_wide(IGNORE_SERIAL_VALUE);
    let data = [1u8];
    // SAFETY: open key, NUL-terminated name, one byte of data.
    let rc = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_BINARY, data.as_ptr(), 1) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(os_error(rc))
    }
}

/// Remove `IgnoreHWSerNum` for this model. The model's key and any other
/// values in it stay. Returns false when the value was not there.
pub fn remove_ignore_serial(vid: u16, pid: u16, revision: u16) -> io::Result<bool> {
    let Some(key) = open(vid, pid, revision, KEY_READ | KEY_WRITE)? else {
        return Ok(false);
    };
    let name = to_wide(IGNORE_SERIAL_VALUE);
    // SAFETY: open key, NUL-terminated name.
    match unsafe { RegDeleteValueW(key.0, name.as_ptr()) } {
        ERROR_SUCCESS => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        code => Err(os_error(code)),
    }
}
