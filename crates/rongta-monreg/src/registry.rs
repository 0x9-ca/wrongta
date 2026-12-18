//! Registry storage for per-port configuration (see the crate docs for the
//! layout).
//!
//! All reads are type-checked (`REG_SZ` / `REG_DWORD` with the right size)
//! and size-bounded; all writes validate their input first. Secret settings
//! are never written, returned or listed.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS,
    KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
};

use crate::{canonical_setting, is_valid_device_path, is_valid_port_name, parse_identity};
pub use crate::{PortConfig, MONITOR_KEY};

/// Largest string value read or written (bytes, including the terminator).
const MAX_STRING_BYTES: u32 = 8 * 1024;
/// Longest registry key name (characters, plus the terminator).
const MAX_KEY_NAME: usize = 256;
/// Longest registry value name (characters, plus the terminator).
const MAX_VALUE_NAME: usize = 16_384;
/// Upper bound for enumeration loops, so a key that keeps changing cannot
/// keep us busy forever.
const MAX_ENUM_ITEMS: u32 = 4096;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn os_error(code: WIN32_ERROR) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn invalid(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, msg.into())
}

/// Open registry key, closed on drop.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: the key was opened by us and is closed exactly once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Registry path (below `HKLM`) of a sub key of the monitor key.
fn monitor_path(sub: Option<&str>) -> Vec<u16> {
    match sub {
        Some(sub) => wide(&format!(r"{MONITOR_KEY}\{sub}")),
        None => wide(MONITOR_KEY),
    }
}

/// `Ports\<port>` after validating the port name.
fn port_sub(port: &str) -> Option<String> {
    is_valid_port_name(port).then(|| format!(r"Ports\{port}"))
}

fn open_key(sub: Option<&str>, access: u32) -> io::Result<Key> {
    let path = monitor_path(sub);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path and a valid out pointer.
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, access, &mut key) };
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(os_error(rc))
    }
}

fn create_key(sub: Option<&str>) -> io::Result<Key> {
    let path = monitor_path(sub);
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
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(os_error(rc))
    }
}

/// Read a `REG_SZ` value of at most [`MAX_STRING_BYTES`]. Other types,
/// oversized values and empty values give `None`.
fn read_string(key: &Key, name: &str) -> Option<String> {
    let name_w = wide(name);
    // A few attempts in case the value grows between the size query and the
    // read (ERROR_MORE_DATA).
    for _ in 0..3 {
        let mut kind = 0u32;
        let mut size = 0u32;
        // SAFETY: valid key and name; null data pointer queries the size.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                null(),
                &mut kind,
                null_mut(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS || kind != REG_SZ || size == 0 || size > MAX_STRING_BYTES {
            return None;
        }
        // u16 buffer: correctly aligned for the UTF-16 data.
        let mut buf = vec![0u16; (size as usize).div_ceil(2)];
        let mut got = (buf.len() * 2) as u32;
        // SAFETY: `buf` has `got` writable bytes.
        let rc = unsafe {
            RegQueryValueExW(
                key.0,
                name_w.as_ptr(),
                null(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut got,
            )
        };
        if rc == ERROR_MORE_DATA {
            continue;
        }
        if rc != ERROR_SUCCESS || kind != REG_SZ {
            return None;
        }
        let units = &buf[..(got as usize / 2).min(buf.len())];
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        let value = String::from_utf16(&units[..end]).ok()?;
        return (!value.is_empty()).then_some(value);
    }
    None
}

/// Read a `REG_DWORD` value (type and size checked).
fn read_dword(key: &Key, name: &str) -> Option<u32> {
    let name_w = wide(name);
    let mut kind = 0u32;
    let mut value = 0u32;
    let mut size = 4u32;
    // SAFETY: `value` provides the 4 bytes announced in `size`.
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            null(),
            &mut kind,
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    (rc == ERROR_SUCCESS && kind == REG_DWORD && size == 4).then_some(value)
}

fn write_value(key: &Key, name: &str, kind: u32, data: &[u8]) -> io::Result<()> {
    let len = u32::try_from(data.len()).map_err(|_| invalid("registry value too large"))?;
    let name_w = wide(name);
    // SAFETY: `data` is valid for `len` bytes.
    let rc = unsafe { RegSetValueExW(key.0, name_w.as_ptr(), 0, kind, data.as_ptr(), len) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(os_error(rc))
    }
}

fn write_string(key: &Key, name: &str, value: &str) -> io::Result<()> {
    if value.contains('\0') {
        return Err(invalid("registry strings cannot contain NUL"));
    }
    let bytes: Vec<u8> = wide(value).iter().flat_map(|u| u.to_le_bytes()).collect();
    if bytes.len() > MAX_STRING_BYTES as usize {
        return Err(invalid("registry string too long"));
    }
    write_value(key, name, REG_SZ, &bytes)
}

fn write_dword(key: &Key, name: &str, value: u32) -> io::Result<()> {
    write_value(key, name, REG_DWORD, &value.to_le_bytes())
}

fn delete_value(key: &Key, name: &str) -> io::Result<()> {
    let name_w = wide(name);
    // SAFETY: valid key and NUL-terminated name.
    let rc = unsafe { RegDeleteValueW(key.0, name_w.as_ptr()) };
    if rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(os_error(rc))
    }
}

/// Raw (UTF-16, without terminator) names of the direct sub keys of `key`.
fn raw_sub_key_names(key: &Key) -> Vec<Vec<u16>> {
    let mut result = Vec::new();
    for index in 0..MAX_ENUM_ITEMS {
        let mut name = [0u16; MAX_KEY_NAME];
        let mut name_len = name.len() as u32;
        // SAFETY: `name` holds `name_len` characters; other outputs unused.
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match rc {
            ERROR_SUCCESS => result.push(name[..(name_len as usize).min(name.len())].to_vec()),
            ERROR_NO_MORE_ITEMS => break,
            // Skip an entry we cannot read instead of hiding the rest.
            _ => continue,
        }
    }
    result
}

/// Names of the direct sub keys of `key` (names that are not valid UTF-16
/// are left out).
fn sub_key_names(key: &Key) -> Vec<String> {
    raw_sub_key_names(key)
        .into_iter()
        .filter_map(|name| String::from_utf16(&name).ok())
        .collect()
}

/// Open `sub` (UTF-16, without terminator) below an open key.
fn open_child(parent: &Key, sub: &[u16], access: u32) -> io::Result<Key> {
    let path: Vec<u16> = sub.iter().copied().chain(Some(0)).collect();
    let mut key: HKEY = null_mut();
    // SAFETY: valid parent key, NUL-terminated path and a valid out pointer.
    let rc = unsafe { RegOpenKeyExW(parent.0, path.as_ptr(), 0, access, &mut key) };
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(os_error(rc))
    }
}

/// Names of the values of `key`.
fn value_names(key: &Key) -> Vec<String> {
    let mut result = Vec::new();
    let mut name = vec![0u16; MAX_VALUE_NAME];
    for index in 0..MAX_ENUM_ITEMS {
        let mut name_len = name.len() as u32;
        // SAFETY: `name` holds `name_len` characters; type and data unused.
        let rc = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                null(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        match rc {
            ERROR_SUCCESS => {
                if let Ok(name) = String::from_utf16(&name[..(name_len as usize).min(name.len())]) {
                    result.push(name);
                }
            }
            ERROR_NO_MORE_ITEMS => break,
            _ => continue,
        }
    }
    result
}

/// All well-formed port names stored in the registry. Sub keys that are not
/// valid RongtaUSB port names are ignored.
pub fn list_ports() -> Vec<String> {
    let Ok(key) = open_key(Some("Ports"), KEY_READ) else {
        return Vec::new();
    };
    sub_key_names(&key)
        .into_iter()
        .filter(|name| is_valid_port_name(name))
        .collect()
}

/// Load one port's configuration. Values of the wrong type, invalid device
/// paths and unparsable identities are treated as missing.
pub fn load_port(port: &str) -> PortConfig {
    let Some(sub) = port_sub(port) else {
        return PortConfig::default();
    };
    let Ok(key) = open_key(Some(&sub), KEY_READ) else {
        return PortConfig::default();
    };
    PortConfig {
        identity: read_string(&key, "Identity").filter(|s| parse_identity(s).is_some()),
        device_path: read_string(&key, "DevicePath").filter(|p| is_valid_device_path(p)),
        timeout_ms: read_dword(&key, "Timeout"),
    }
}

/// Persist one port's configuration (only the fields that are set).
///
/// Fails without writing anything when the port name, the identity or the
/// device path is malformed.
pub fn try_save_port(port: &str, config: &PortConfig) -> io::Result<()> {
    let sub = port_sub(port).ok_or_else(|| invalid(format!("invalid port name {port:?}")))?;
    if let Some(identity) = &config.identity {
        if parse_identity(identity).is_none() {
            return Err(invalid(format!("invalid device identity {identity:?}")));
        }
    }
    if let Some(path) = &config.device_path {
        if !is_valid_device_path(path) {
            return Err(invalid(format!("invalid device path {path:?}")));
        }
    }
    let key = create_key(Some(&sub))?;
    if let Some(identity) = config.device_id() {
        write_string(&key, "Identity", &identity.to_string())?;
    }
    if let Some(path) = &config.device_path {
        write_string(&key, "DevicePath", path)?;
    }
    if let Some(timeout) = config.timeout_ms {
        write_dword(&key, "Timeout", crate::clamp_timeout_ms(Some(timeout)))?;
    }
    Ok(())
}

/// [`try_save_port`] returning `true` on success.
pub fn save_port(port: &str, config: &PortConfig) -> bool {
    try_save_port(port, config).is_ok()
}

/// Read a string value stored directly under the monitor's registry key.
pub fn load_global(name: &str) -> Option<String> {
    let key = open_key(None, KEY_READ).ok()?;
    read_string(&key, name)
}

/// Store a string value directly under the monitor's registry key.
pub fn save_global(name: &str, value: &str) -> bool {
    if name.is_empty() || name.contains(['\\', '\0']) {
        return false;
    }
    create_key(None)
        .and_then(|key| write_string(&key, name, value))
        .is_ok()
}

/// Validate and store one named setting for a port
/// (`Ports\<port>\Settings\<id>`), in canonical form.
///
/// Unknown ids, invalid values and secret settings are rejected.
pub fn try_save_setting(port: &str, id: &str, value: &str) -> io::Result<()> {
    let sub = port_sub(port).ok_or_else(|| invalid(format!("invalid port name {port:?}")))?;
    let text = canonical_setting(id, value).map_err(|e| invalid(e.to_string()))?;
    let key = create_key(Some(&format!(r"{sub}\Settings")))?;
    write_string(&key, id, &text)
}

/// [`try_save_setting`] returning `true` on success.
///
/// The names are the setting ids from `rongta-settings`, so the GUI, the
/// installer and the XcvData interface all agree on the layout.
pub fn save_setting(port: &str, id: &str, value: &str) -> bool {
    try_save_setting(port, id, value).is_ok()
}

/// Read one setting of a port. Secret settings, unknown ids and stored
/// values that no longer validate give `None`.
pub fn load_setting(port: &str, id: &str) -> Option<String> {
    let sub = port_sub(port)?;
    let key = open_key(Some(&format!(r"{sub}\Settings")), KEY_READ).ok()?;
    let raw = read_string(&key, id)?;
    canonical_setting(id, &raw).ok()
}

/// All valid, non-secret settings stored for a port, in canonical form.
pub fn list_settings(port: &str) -> Vec<(String, String)> {
    let Some(sub) = port_sub(port) else {
        return Vec::new();
    };
    let Ok(key) = open_key(Some(&format!(r"{sub}\Settings")), KEY_READ) else {
        return Vec::new();
    };
    value_names(&key)
        .into_iter()
        .filter_map(|id| {
            let raw = read_string(&key, &id)?;
            let text = canonical_setting(&id, &raw).ok()?;
            Some((id, text))
        })
        .collect()
}

/// Delete every secret setting value from an open `Settings` key.
fn delete_secret_values(key: &Key) -> io::Result<()> {
    let mut result = Ok(());
    for def in rongta_settings::SETTING_DEFS
        .iter()
        .filter(|d| d.is_secret())
    {
        if let Err(e) = delete_value(key, def.id) {
            if result.is_ok() {
                result = Err(e);
            }
        }
    }
    result
}

/// Delete every secret setting value (such as a plaintext `wifi_key`
/// written by older versions) stored for a port.
pub fn purge_secrets(port: &str) -> io::Result<()> {
    let sub = port_sub(port).ok_or_else(|| invalid(format!("invalid port name {port:?}")))?;
    let key = match open_key(Some(&format!(r"{sub}\Settings")), KEY_READ | KEY_WRITE) {
        Ok(key) => key,
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => return Ok(()),
        Err(e) => return Err(e),
    };
    delete_secret_values(&key)
}

/// [`purge_secrets`] for every port key, including keys whose names the
/// current validation no longer accepts (earlier versions created ports for
/// serial numbers of any length). Each key is opened by the name the
/// registry enumerated, below the `Ports` key, so no name is ever built
/// from outside input. Returns the first error.
pub fn purge_all_secrets() -> io::Result<()> {
    let ports = match open_key(Some("Ports"), KEY_READ) {
        Ok(key) => key,
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => return Ok(()),
        Err(e) => return Err(e),
    };
    let settings_suffix: Vec<u16> = r"\Settings".encode_utf16().collect();
    let mut result = Ok(());
    for name in raw_sub_key_names(&ports) {
        let sub: Vec<u16> = name.iter().chain(&settings_suffix).copied().collect();
        let outcome = match open_child(&ports, &sub, KEY_READ | KEY_WRITE) {
            Ok(key) => delete_secret_values(&key),
            Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(()),
            Err(e) => Err(e),
        };
        if let Err(e) = outcome {
            if result.is_ok() {
                result = Err(e);
            }
        }
    }
    result
}

/// Remove a port with all its values and sub keys from the registry.
///
/// Returns an error of kind `NotFound` (raw `ERROR_FILE_NOT_FOUND`) when the
/// port is not stored.
pub fn delete_port(port: &str) -> io::Result<()> {
    if !is_valid_port_name(port) {
        return Err(invalid(format!("invalid port name {port:?}")));
    }
    let parent = open_key(Some("Ports"), KEY_ALL_ACCESS)?;
    let name = wide(port);
    // SAFETY: valid key and NUL-terminated sub key name; RegDeleteTreeW
    // removes the named key together with all of its sub keys and values.
    let rc = unsafe { RegDeleteTreeW(parent.0, name.as_ptr()) };
    if rc == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(os_error(rc))
    }
}

/// True when the registry has a configured entry for the port.
pub fn has_port(port: &str) -> bool {
    port_sub(port).is_some_and(|sub| open_key(Some(&sub), KEY_READ).is_ok())
}
