//! The registry store under `HKLM\SOFTWARE\wrongta`: the USB ID opt-in
//! list (the only value written), the read-only store report of
//! `install --check-only`, and the removal of the whole `Ports` key that
//! development builds after v0.3.0 left ([`remove_legacy_ports`], rules in
//! [`crate::legacy`]). Nothing creates or writes `Ports` any more.
//!
//! It also deletes plain-text Wi-Fi keys below the old monitor's own key
//! ([`remove_monitor_secrets`], rules in [`crate::monitor_secrets`]).

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, WIN32_ERROR,
};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumKeyExW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_READ,
    KEY_SET_VALUE, KEY_WRITE, REG_MULTI_SZ, REG_OPTION_NON_VOLATILE, REG_OPTION_OPEN_LINK,
};

pub use crate::{PortConfig, MONITOR_KEY};

/// Largest string value read or written (bytes, including the terminator).
const MAX_STRING_BYTES: u32 = 8 * 1024;
/// Longest registry key name (characters, plus the terminator).
const MAX_KEY_NAME: usize = 256;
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
        Some(sub) => wide(&format!(r"{}\{sub}", crate::STORE_KEY)),
        None => wide(crate::STORE_KEY),
    }
}

/// Every open of the store uses the 64-bit registry view, so a 32-bit
/// process never reads or writes `SOFTWARE\WOW6432Node\wrongta`.
const STORE_VIEW: u32 = windows_sys::Win32::System::Registry::KEY_WOW64_64KEY;

/// Owner and DACL of an open key, checked with [`crate::store_acl_trusted`].
fn key_trusted(key: &Key) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_REGISTRY_KEY,
    };
    use windows_sys::Win32::Security::{
        GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    const ACCESS_ALLOWED: u8 = 0;
    const ACCESS_DENIED: u8 = 1;
    const INHERIT_ONLY: u8 = 0x08;

    fn sid_string(sid: PSID) -> Option<String> {
        let mut text: windows_sys::core::PWSTR = null_mut();
        // SAFETY: `sid` points into a security descriptor we hold.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
            return None;
        }
        let mut len = 0usize;
        // SAFETY: NUL-terminated string allocated by the call above.
        while len < 256 && unsafe { *text.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` units read above.
        let s = String::from_utf16(unsafe { std::slice::from_raw_parts(text, len) }).ok();
        // SAFETY: allocated by ConvertSidToStringSidW with LocalAlloc.
        unsafe { LocalFree(text.cast()) };
        s
    }

    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: open key handle, valid out pointers. The descriptor is freed
    // below and the SID and DACL pointers point into it.
    let rc = unsafe {
        GetSecurityInfo(
            key.0 as HANDLE,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(os_error(rc));
    }
    let result = (|| {
        let owner = sid_string(owner)?;
        if dacl.is_null() {
            return Some(crate::store_acl_trusted(&owner, None));
        }
        // SAFETY: non-null DACL inside `sd`.
        let count = unsafe { (*dacl).AceCount };
        let mut aces = Vec::with_capacity(usize::from(count));
        for index in 0..u32::from(count) {
            let mut ace: *mut core::ffi::c_void = null_mut();
            // SAFETY: valid DACL and an index below its ACE count.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return None;
            }
            // SAFETY: every ACE starts with an ACE_HEADER.
            let header = unsafe { *(ace as *const ACE_HEADER) };
            if header.AceType != ACCESS_ALLOWED && header.AceType != ACCESS_DENIED {
                // Object and callback ACEs are not expected here: refuse.
                return None;
            }
            // The mask and the whole SID must lie inside the ACE (the
            // shared rule's size check). The SubAuthorityCount byte at
            // offset 9 is read only when the ACE has at least 16 bytes.
            // SAFETY: AceSize >= 16 was checked first, so offset 9 is inside the ACE.
            if header.AceSize < 16
                || !rongta_usb::trust::allow_ace_sid_fits(header.AceSize, unsafe {
                    *ace.cast::<u8>().add(9)
                })
            {
                return None;
            }
            // SAFETY: allowed and denied ACEs share the ACCESS_ALLOWED_ACE
            // layout. The SID starts at `SidStart`.
            let typed = ace as *const ACCESS_ALLOWED_ACE;
            let mask = unsafe { (*typed).Mask };
            let sid = unsafe { std::ptr::addr_of!((*typed).SidStart) } as PSID;
            aces.push(crate::StoreAce {
                deny: header.AceType == ACCESS_DENIED,
                inherit_only: header.AceFlags & INHERIT_ONLY != 0,
                mask,
                sid: sid_string(sid)?,
            });
        }
        Some(crate::store_acl_trusted(&owner, Some(&aces)))
    })();
    // SAFETY: allocated by GetSecurityInfo with LocalAlloc.
    unsafe { LocalFree(sd) };
    Ok(result.unwrap_or(false))
}

fn untrusted_store() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!(
            r"HKLM\{} can be changed by accounts other than SYSTEM and Administrators, so it \
              is not used. Delete it as an administrator and run install again",
            crate::STORE_KEY
        ),
    )
}

/// Create the store root with [`crate::STORE_SDDL`].
fn create_store_root() -> io::Result<()> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
    let sddl = wide(crate::STORE_SDDL);
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: NUL-terminated SDDL, valid out pointer.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let path = monitor_path(None);
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    // SAFETY: NUL-terminated path, a security descriptor that outlives the
    // call, valid out pointers.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE | STORE_VIEW,
            &attributes,
            &mut key,
            &mut disposition,
        )
    };
    // SAFETY: allocated by the conversion above with LocalAlloc.
    unsafe { LocalFree(sd) };
    if rc != ERROR_SUCCESS {
        return Err(os_error(rc));
    }
    // Created now or by someone else a moment ago: check it either way.
    if key_trusted(&Key(key))? {
        Ok(())
    } else {
        Err(untrusted_store())
    }
}

/// Refuse a store root that someone other than SYSTEM, Administrators or
/// TrustedInstaller owns or can write. With `create`, a missing root is
/// created with [`crate::STORE_SDDL`].
fn check_store_root(create: bool) -> io::Result<()> {
    let path = monitor_path(None);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path and a valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ | STORE_VIEW, &mut key)
    };
    match rc {
        ERROR_SUCCESS => {
            if key_trusted(&Key(key))? {
                Ok(())
            } else {
                Err(untrusted_store())
            }
        }
        ERROR_FILE_NOT_FOUND if create => create_store_root(),
        code => Err(os_error(code)),
    }
}

fn open_key(sub: Option<&str>, access: u32) -> io::Result<Key> {
    check_store_root(false)?;
    let path = monitor_path(sub);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path and a valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, access | STORE_VIEW, &mut key)
    };
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(os_error(rc))
    }
}

/// Open (or create) the store root HKLM\SOFTWARE\wrongta itself, the
/// home of the USB ID opt-in list. It takes no sub key on purpose: no code
/// path can create a Ports record (or any other key below the root).
fn create_root_key() -> io::Result<Key> {
    check_store_root(true)?;
    let path = monitor_path(None);
    let mut key: HKEY = null_mut();
    let mut disposition = 0u32;
    // SAFETY: NUL-terminated path, default security (inherited from the
    // checked root), valid out pointers.
    let rc = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_READ | KEY_WRITE | STORE_VIEW,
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

/// Read-only report on the store root for `install --check-only`: `None`
/// when the key does not exist, else the trust verdict every writer of the
/// store applies ([`check_store_root`]) and the key's owner and DACL as
/// SDDL. Opens the key for reading only and creates nothing.
pub fn store_root_report() -> io::Result<Option<(bool, String)>> {
    use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
        SE_REGISTRY_KEY,
    };
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };
    let path = monitor_path(None);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path and a valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ | STORE_VIEW, &mut key)
    };
    if rc == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ERROR_SUCCESS {
        return Err(os_error(rc));
    }
    let key = Key(key);
    let trusted = key_trusted(&key)?;
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: open key handle, valid out pointer. Freed below.
    let rc = unsafe {
        GetSecurityInfo(
            key.0 as HANDLE,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(os_error(rc));
    }
    let mut text: *mut u16 = null_mut();
    let mut len = 0u32;
    // SAFETY: descriptor from GetSecurityInfo, valid out pointers.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut text,
            &mut len,
        )
    };
    let sddl = if ok != 0 && !text.is_null() {
        // SAFETY: `len` UTF-16 units including the terminator, from the call above.
        let units = unsafe { std::slice::from_raw_parts(text, len as usize) };
        let s = String::from_utf16_lossy(units).trim_end_matches('\0').to_string();
        // SAFETY: allocated by the conversion with LocalAlloc.
        unsafe { LocalFree(text.cast()) };
        s
    } else {
        "(SDDL unavailable)".to_string()
    };
    // SAFETY: allocated by GetSecurityInfo with LocalAlloc.
    unsafe { LocalFree(sd) };
    Ok(Some((trusted, sddl)))
}

/// Store the administrator's USB ID opt-in list
/// (`rongta_usb::usb_ids::OPT_IN_VALUE`, `REG_MULTI_SZ`) directly under the
/// store root, or remove the value when `ids` is empty. Every ID must pass
/// `rongta_usb::usb_ids::check_opt_in`.
///
/// The root is created with [`crate::STORE_SDDL`] when it is missing. An
/// existing root that someone other than SYSTEM, Administrators or
/// TrustedInstaller owns or can write is refused with the store's own error
/// and is never re-secured: a tampered key is reported once and an
/// administrator decides what to do with it. Every writer of the store
/// (settings, port records, this list) behaves the same way. The opened
/// handle is checked again, so a root swapped after the first check is
/// refused too.
pub fn save_opt_in_ids(ids: &[(u16, u16)]) -> io::Result<()> {
    use rongta_usb::usb_ids::{check_opt_in, format_usb_id, OPT_IN_VALUE};
    let mut data: Vec<u16> = Vec::new();
    for &id in ids {
        check_opt_in(id).map_err(invalid)?;
        data.extend(format_usb_id(id).encode_utf16());
        data.push(0);
    }
    let key = create_root_key()?;
    if !key_trusted(&key)? {
        return Err(untrusted_store());
    }
    if ids.is_empty() {
        return delete_value(&key, OPT_IN_VALUE);
    }
    data.push(0);
    let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
    if bytes.len() > MAX_STRING_BYTES as usize {
        return Err(invalid("too many USB IDs"));
    }
    write_value(&key, OPT_IN_VALUE, REG_MULTI_SZ, &bytes)
}

// -- Removal of the old port monitor's store (Ports) ---------------------------------

/// Name of the old store's key below the root. The only key ever deleted.
const PORTS: &str = "Ports";

/// Open `sub` (UTF-16, without terminator) below `parent` WITHOUT following
/// a registry link: a link key opens as itself (`REG_OPTION_OPEN_LINK`).
fn open_no_follow(parent: HKEY, sub: &[u16], access: u32) -> io::Result<Key> {
    let path: Vec<u16> = sub.iter().copied().chain(Some(0)).collect();
    let mut key: HKEY = null_mut();
    // SAFETY: valid parent key, NUL-terminated path and a valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(
            parent,
            path.as_ptr(),
            REG_OPTION_OPEN_LINK,
            access | STORE_VIEW,
            &mut key,
        )
    };
    if rc == ERROR_SUCCESS {
        Ok(Key(key))
    } else {
        Err(os_error(rc))
    }
}

/// True when the key (opened with [`open_no_follow`]) is a registry link:
/// it then holds the `SymbolicLinkValue` value.
fn key_is_link(key: &Key) -> io::Result<bool> {
    value_exists(key, "SymbolicLinkValue")
}

/// True when the key holds the value `name`. Its content is never read.
fn value_exists(key: &Key, name: &str) -> io::Result<bool> {
    let name = wide(name);
    let mut size = 0u32;
    // SAFETY: valid key, NUL-terminated name, only the size is asked for.
    let rc = unsafe {
        RegQueryValueExW(key.0, name.as_ptr(), null(), null_mut(), null_mut(), &mut size)
    };
    match rc {
        ERROR_SUCCESS | ERROR_MORE_DATA => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        code => Err(os_error(code)),
    }
}

/// The direct sub key names of `key` (UTF-16, without terminator). Unlike
/// a lenient listing, any entry that cannot be read is an error: the
/// removal must have seen every key before it deletes anything.
fn child_names_strict(key: &Key) -> io::Result<Vec<Vec<u16>>> {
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
            ERROR_NO_MORE_ITEMS => return Ok(result),
            code => return Err(os_error(code)),
        }
    }
    Err(invalid("too many keys below the old store"))
}

/// The trusted store root for reading, or `None` when it does not exist.
fn open_store_root_read() -> io::Result<Option<Key>> {
    match open_key(None, KEY_READ) {
        Ok(key) => Ok(Some(key)),
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `Ports` below the trusted root, opened without following a link, or
/// `None` when it (or the root) does not exist.
fn open_ports_no_follow() -> io::Result<Option<Key>> {
    let Some(root) = open_store_root_read()? else {
        return Ok(None);
    };
    match open_no_follow(root.0, &wide(PORTS)[..PORTS.len()], KEY_READ) {
        Ok(key) => Ok(Some(key)),
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Every key below `Ports`, walked without following links, down to one
/// level deeper than earlier versions wrote (so a deeper tree is seen and
/// refused). Link keys are listed and never entered.
fn ports_tree_entries() -> io::Result<Option<Vec<crate::legacy::TreeEntry>>> {
    use crate::legacy::{TreeEntry, MAX_PORTS_DEPTH, MAX_PORTS_KEYS};
    let Some(ports) = open_ports_no_follow()? else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    let mut stack: Vec<(Vec<String>, Key)> = vec![(Vec::new(), ports)];
    while let Some((path, key)) = stack.pop() {
        for raw in child_names_strict(&key)? {
            let child = open_no_follow(key.0, &raw, KEY_READ)?;
            let is_link = key_is_link(&child)?;
            let mut child_path = path.clone();
            child_path.push(String::from_utf16_lossy(&raw));
            if entries.len() > MAX_PORTS_KEYS {
                return Err(invalid("too many keys below the old store"));
            }
            if !is_link && child_path.len() <= MAX_PORTS_DEPTH {
                stack.push((child_path.clone(), child));
            }
            entries.push(TreeEntry {
                path: child_path,
                is_link,
            });
        }
    }
    Ok(Some(entries))
}

/// True when `Ports` itself is a registry link.
fn ports_key_is_link() -> io::Result<bool> {
    match open_ports_no_follow()? {
        Some(key) => key_is_link(&key),
        None => Ok(false),
    }
}

/// Delete `Ports` with its sub keys and values. Only this fixed name below
/// the trusted root is deleted: the root and its values stay.
fn delete_ports_key() -> io::Result<()> {
    let root = open_key(None, KEY_ALL_ACCESS)?;
    let name = wide(PORTS);
    // SAFETY: valid key and NUL-terminated sub key name; RegDeleteTreeW
    // removes the named key together with all of its sub keys and values.
    let rc = unsafe { RegDeleteTreeW(root.0, name.as_ptr()) };
    match rc {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(os_error(code)),
    }
}

/// The Windows [`crate::legacy::PortsStore`]: `Ports` below the store root
/// in the 64-bit view, after the root's owner and access list were checked
/// (an untrusted root is refused), never following a registry link.
///
/// Between the walk and the delete only an account that can write the
/// trusted root (SYSTEM, Administrators, TrustedInstaller) could swap a key
/// for a link, and such an account needs no link to do harm.
pub struct RegistryPortsStore;

impl crate::legacy::PortsStore for RegistryPortsStore {
    fn ports_tree(&mut self) -> io::Result<Option<Vec<crate::legacy::TreeEntry>>> {
        ports_tree_entries()
    }
    fn ports_is_link(&mut self) -> io::Result<bool> {
        ports_key_is_link()
    }
    fn delete_ports(&mut self) -> io::Result<()> {
        delete_ports_key()
    }
    fn ports_exists(&mut self) -> io::Result<bool> {
        Ok(open_ports_no_follow()?.is_some())
    }
}

/// Remove the old store's `Ports` key (see [`crate::legacy`]).
pub fn remove_legacy_ports() -> Result<crate::legacy::Removal, crate::legacy::RemovalError> {
    crate::legacy::remove_legacy_ports(&mut RegistryPortsStore)
}

/// Read-only, for `install --check-only`: the record names below `Ports`
/// (printable), or `None` when there is no `Ports` key.
pub fn legacy_ports_report() -> io::Result<Option<Vec<String>>> {
    Ok(ports_tree_entries()?.map(|tree| {
        tree.iter()
            .filter(|e| e.path.len() == 1)
            .map(|e| crate::legacy::printable_name(&e.path[0]))
            .collect()
    }))
}

// -- Wi-Fi keys below the old monitor's own key --------------------------------------

/// Open one level of the old monitor's key from the handle of the level
/// above, or `None` when it is absent. Every handle is checked for a link
/// before use, including a Settings handle reopened for the delete, because
/// the key could have been replaced since it was read.
fn open_monitor_key(parent: HKEY, name: &[u16], access: u32) -> io::Result<Option<Key>> {
    match open_no_follow(parent, name, access) {
        Ok(key) if key_is_link(&key)? => Err(invalid("The monitor store contains a registry link.")),
        Ok(key) => Ok(Some(key)),
        Err(e) if e.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// `Ports` below the old monitor's key, or `None` when either is absent.
fn open_monitor_ports() -> io::Result<Option<Key>> {
    let path = wide(MONITOR_KEY);
    let Some(monitor) = open_monitor_key(HKEY_LOCAL_MACHINE, &path[..path.len() - 1], KEY_READ)? else {
        return Ok(None);
    };
    open_monitor_key(monitor.0, &wide(PORTS)[..PORTS.len()], KEY_READ)
}

/// `Settings` of the record `name`, or `None` when either is absent.
fn monitor_settings(ports: &Key, name: &[u16], write: bool) -> io::Result<Option<Key>> {
    if name.is_empty() || name.contains(&0) || name.contains(&(b'\\' as u16)) {
        return Err(invalid("The monitor record name is invalid."));
    }
    let Some(record) = open_monitor_key(ports.0, name, KEY_READ)? else {
        return Ok(None);
    };
    let access = if write { KEY_READ | KEY_SET_VALUE } else { KEY_READ };
    let settings = wide("Settings");
    open_monitor_key(record.0, &settings[..settings.len() - 1], access)
}

/// Delete the value of a secret setting. Any other name is refused.
fn delete_monitor_secret(key: &Key, id: &str) -> io::Result<()> {
    if !rongta_settings::is_secret(id) {
        return Err(invalid("Only secret settings can be removed."));
    }
    delete_value(key, id)
}

/// The Windows [`crate::monitor_secrets::MonitorStore`]: the open `Ports`
/// key, or `None` when it is absent.
struct RegistryMonitorStore(Option<Key>);

impl crate::monitor_secrets::MonitorStore for RegistryMonitorStore {
    type Key = Key;

    fn records(&self) -> io::Result<Option<Vec<Vec<u16>>>> {
        self.0.as_ref().map(child_names_strict).transpose()
    }
    fn settings(&self, record: &[u16], write: bool) -> io::Result<Option<Key>> {
        match &self.0 {
            Some(ports) => monitor_settings(ports, record, write),
            None => Ok(None),
        }
    }
    fn exists(&self, key: &Key, id: &str) -> io::Result<bool> {
        value_exists(key, id)
    }
    fn delete(&mut self, key: &Key, id: &str) -> io::Result<()> {
        delete_monitor_secret(key, id)
    }
}

/// Delete the Wi-Fi keys that earlier versions left (see
/// [`crate::monitor_secrets`]).
pub fn remove_monitor_secrets() -> io::Result<crate::monitor_secrets::Report> {
    crate::monitor_secrets::scan(&mut RegistryMonitorStore(open_monitor_ports()?), true)
}

/// Read-only, for `install --check-only`: how many records hold a Wi-Fi
/// key, or `None` when the store is absent.
pub fn monitor_secrets_report() -> io::Result<Option<usize>> {
    let report = crate::monitor_secrets::scan(&mut RegistryMonitorStore(open_monitor_ports()?), false)?;
    if let Some(e) = report.first_error {
        return Err(e);
    }
    Ok((!report.absent).then_some(report.records))
}
