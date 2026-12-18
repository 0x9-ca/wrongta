//! Registry storage for per-port configuration.
//!
//! Configuration lives under the monitor's registry key:
//!
//! ```text
//! HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor\Ports\<port>
//!     Identity   REG_SZ    stable device identity (for pinned/offline ports)
//!     DevicePath REG_SZ    explicit device interface path override
//!     Timeout    REG_DWORD I/O timeout in milliseconds
//! ```

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ,
};

/// Registry key of the monitor (must match the name used when the monitor is
/// registered with the spooler).
pub const MONITOR_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor";

/// One port's stored configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortConfig {
    pub identity: Option<String>,
    pub device_path: Option<String>,
    pub timeout_ms: Option<u32>,
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn open_key(sub: &str, access: u32) -> Option<Key> {
    let path = wide(&format!(r"{MONITOR_KEY}\{sub}"));
    let mut key: HKEY = null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, access, &mut key) };
    if rc == ERROR_SUCCESS {
        Some(Key(key))
    } else {
        None
    }
}

fn create_key(sub: &str) -> Option<Key> {
    let path = wide(&format!(r"{MONITOR_KEY}\{sub}"));
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            std::ptr::null_mut(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if rc == ERROR_SUCCESS {
        Some(Key(key))
    } else {
        None
    }
}

fn read_string(key: &Key, name: &str) -> Option<String> {
    let name_w = wide(name);
    let mut kind = 0u32;
    let mut size = 0u32;
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut size,
        )
    };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let units: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn read_dword(key: &Key, name: &str) -> Option<u32> {
    let name_w = wide(name);
    let mut kind = 0u32;
    let mut value = 0u32;
    let mut size = 4u32;
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            &mut value as *mut u32 as *mut u8,
            &mut size,
        )
    };
    if rc == ERROR_SUCCESS {
        Some(value)
    } else {
        None
    }
}

fn write_value(key: &Key, name: &str, kind: u32, data: &[u8]) -> bool {
    let name_w = wide(name);
    let rc = unsafe {
        RegSetValueExW(
            key.0,
            name_w.as_ptr(),
            0,
            kind,
            data.as_ptr(),
            data.len() as u32,
        )
    };
    rc == ERROR_SUCCESS
}

fn write_string(key: &Key, name: &str, value: &str) -> bool {
    let mut data: Vec<u16> = OsStr::new(value).encode_wide().collect();
    data.push(0);
    let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
    write_value(key, name, REG_SZ, &bytes)
}

fn write_dword(key: &Key, name: &str, value: u32) -> bool {
    write_value(key, name, REG_DWORD, &value.to_le_bytes())
}

/// All ports stored in the registry.
pub fn list_ports() -> Vec<String> {
    let Some(key) = open_key("Ports", KEY_READ) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        result.push(String::from_utf16_lossy(&name[..name_len as usize]));
        index += 1;
    }
    result
}

/// Load one port's configuration.
pub fn load_port(port: &str) -> PortConfig {
    let Some(key) = open_key(&format!(r"Ports\{port}"), KEY_READ) else {
        return PortConfig::default();
    };
    PortConfig {
        identity: read_string(&key, "Identity"),
        device_path: read_string(&key, "DevicePath"),
        timeout_ms: read_dword(&key, "Timeout"),
    }
}

/// Persist one port's configuration.
pub fn save_port(port: &str, config: &PortConfig) -> bool {
    let Some(key) = create_key(&format!(r"Ports\{port}")) else {
        return false;
    };
    let mut ok = true;
    if let Some(identity) = &config.identity {
        ok &= write_string(&key, "Identity", identity);
    }
    if let Some(path) = &config.device_path {
        ok &= write_string(&key, "DevicePath", path);
    }
    if let Some(timeout) = config.timeout_ms {
        ok &= write_dword(&key, "Timeout", timeout);
    }
    ok
}

/// Read a value stored directly under the monitor's registry key.
pub fn load_global(name: &str) -> Option<String> {
    let path = wide(MONITOR_KEY);
    let mut key: HKEY = null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let key = Key(key);
    read_string(&key, name)
}

/// Store a value directly under the monitor's registry key.
pub fn save_global(name: &str, value: &str) -> bool {
    let path = wide(MONITOR_KEY);
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            std::ptr::null_mut(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE,
            std::ptr::null(),
            &mut key,
            &mut disposition,
        )
    };
    if rc != ERROR_SUCCESS {
        return false;
    }
    let key = Key(key);
    write_string(&key, name, value)
}

/// Store one named setting for a port (`Ports\<port>\Settings\<name>`).
///
/// The names are the setting ids from `rongta-settings`, so the GUI, the
/// installer and the XcvData interface all agree on the layout.
pub fn save_setting(port: &str, name: &str, value: &str) -> bool {
    let Some(key) = create_key(&format!(r"Ports\{port}\Settings")) else {
        return false;
    };
    write_string(&key, name, value)
}

/// Read one named setting of a port.
pub fn load_setting(port: &str, name: &str) -> Option<String> {
    let key = open_key(&format!(r"Ports\{port}\Settings"), KEY_READ)?;
    read_string(&key, name)
}

/// All stored settings of a port.
pub fn list_settings(port: &str) -> Vec<(String, String)> {
    let Some(key) = open_key(&format!(r"Ports\{port}\Settings"), KEY_READ) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 256];
        let mut name_len = name.len() as u32;
        let mut kind = 0u32;
        let mut size = 0u32;
        let rc = unsafe {
            RegEnumValueW(
                key.0,
                index,
                name.as_mut_ptr(),
                &mut name_len,
                std::ptr::null(),
                &mut kind,
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name[..name_len as usize]);
        if let Some(value) = read_string(&key, &name) {
            result.push((name, value));
        }
        index += 1;
    }
    result
}

/// Remove a port and its stored settings from the registry.
pub fn delete_port(port: &str) -> bool {
    // Remove the settings subkey first so the port key can be deleted on
    // every supported Windows version.
    let settings = wide(&format!(r"{MONITOR_KEY}\Ports\{port}\Settings"));
    unsafe {
        RegDeleteKeyW(HKEY_LOCAL_MACHINE, settings.as_ptr());
    }
    let parent = wide(&format!(r"{MONITOR_KEY}\Ports"));
    let name = wide(port);
    let mut key: HKEY = null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, parent.as_ptr(), 0, KEY_WRITE, &mut key) };
    if rc != ERROR_SUCCESS {
        return false;
    }
    let rc = unsafe { RegDeleteKeyW(key, name.as_ptr()) };
    unsafe { RegCloseKey(key) };
    rc == ERROR_SUCCESS
}

/// True when the registry has a configured entry for the port.
#[allow(dead_code)]
pub fn has_port(port: &str) -> bool {
    open_key(&format!(r"Ports\{port}"), KEY_READ).is_some()
}

// Silence the unused warning for ERROR_FILE_NOT_FOUND on non-Windows toolchains.
#[allow(dead_code)]
fn file_not_found() -> u32 {
    ERROR_FILE_NOT_FOUND
}
