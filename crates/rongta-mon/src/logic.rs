//! Platform-independent parts of the port monitor: handle tables, port
//! resolution, `EnumPorts` buffer layout, XcvData command handling and
//! input decoding. Kept free of Win32 calls so it is unit-tested on the host.

use std::collections::BTreeMap;
use std::io;
use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use rongta_monreg::{
    canonical_setting, identity_from_port_name, is_valid_device_path, is_valid_port_name,
    parse_identity, PortConfig, SettingError, MAX_TIMEOUT_MS, MIN_TIMEOUT_MS, MONITOR_NAME,
    PORT_DESCRIPTION,
};
use rongta_usb::{normalize_device_key, DeviceId, UsbPrinter};

/// Win32 error codes used by the monitor (checked against `windows-sys` in
/// `port.rs`).
pub mod codes {
    pub const ERROR_FILE_NOT_FOUND: u32 = 2;
    pub const ERROR_ACCESS_DENIED: u32 = 5;
    pub const ERROR_INVALID_DATA: u32 = 13;
    pub const ERROR_WRITE_FAULT: u32 = 29;
    pub const ERROR_GEN_FAILURE: u32 = 31;
    pub const ERROR_NOT_SUPPORTED: u32 = 50;
    pub const ERROR_INVALID_PARAMETER: u32 = 87;
    pub const ERROR_SEM_TIMEOUT: u32 = 121;
    pub const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    pub const ERROR_INVALID_NAME: u32 = 123;
    pub const ERROR_BUSY: u32 = 170;
    pub const ERROR_ALREADY_EXISTS: u32 = 183;
    pub const ERROR_DEVICE_NOT_CONNECTED: u32 = 1167;
    pub const ERROR_INTERNAL_ERROR: u32 = 1359;
    pub const ERROR_UNKNOWN_PORT: u32 = 1796;
}

use codes::*;

/// `SERVER_ACCESS_ADMINISTER` (`winspool.h`).
pub const SERVER_ACCESS_ADMINISTER: u32 = 0x0000_0001;

/// Largest accepted `XcvData` input (bytes).
pub const MAX_XCV_INPUT: usize = 64 * 1024;

// ---------------------------------------------------------------------------
// Handle tables
// ---------------------------------------------------------------------------

/// Next handle value. Shared by every table, so a port handle and an Xcv
/// handle never have the same value either.
static NEXT_HANDLE: AtomicUsize = AtomicUsize::new(1);

/// Map from opaque handle values given to the spooler to live objects.
///
/// Every callback looks its handle up here and gets an `Arc`, so a handle
/// that was never issued (or was already closed) is rejected instead of
/// being dereferenced, and closing a handle while another thread still uses
/// it only drops the object when that thread is done.
///
/// Handle values come from a process-wide counter, not from object
/// addresses, so a closed handle never names a later object (the counter
/// would have to wrap around, which skips values still in use).
pub struct HandleTable<T> {
    map: Mutex<BTreeMap<usize, Arc<T>>>,
}

impl<T> HandleTable<T> {
    pub const fn new() -> Self {
        HandleTable {
            map: Mutex::new(BTreeMap::new()),
        }
    }

    fn map(&self) -> MutexGuard<'_, BTreeMap<usize, Arc<T>>> {
        // The map stays consistent even if a holder panicked.
        self.map.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Store `value` and return its handle value (never 0 and never
    /// `INVALID_HANDLE_VALUE`).
    pub fn insert(&self, value: T) -> usize {
        let mut map = self.map();
        loop {
            let handle = NEXT_HANDLE.fetch_add(1, Ordering::Relaxed);
            if handle != 0 && handle != usize::MAX && !map.contains_key(&handle) {
                map.insert(handle, Arc::new(value));
                return handle;
            }
        }
    }

    pub fn get(&self, handle: usize) -> Option<Arc<T>> {
        self.map().get(&handle).cloned()
    }

    pub fn remove(&self, handle: usize) -> Option<Arc<T>> {
        self.map().remove(&handle)
    }

    /// Remove every entry (monitor shutdown).
    pub fn clear(&self) -> Vec<Arc<T>> {
        std::mem::take(&mut *self.map()).into_values().collect()
    }
}

/// Lock a mutex, recovering the data if a previous holder panicked (every
/// FFI entry point contains panics, so the state is still consistent).
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Win32 error code for an I/O error: the OS code when there is one,
/// otherwise a code that matches the error kind.
pub fn io_error_code(e: &io::Error) -> u32 {
    if let Some(code) = e.raw_os_error().and_then(|c| u32::try_from(c).ok()) {
        if code != 0 {
            return code;
        }
    }
    match e.kind() {
        io::ErrorKind::NotFound => ERROR_DEVICE_NOT_CONNECTED,
        io::ErrorKind::TimedOut => ERROR_SEM_TIMEOUT,
        io::ErrorKind::PermissionDenied => ERROR_ACCESS_DENIED,
        io::ErrorKind::InvalidInput => ERROR_INVALID_PARAMETER,
        io::ErrorKind::InvalidData => ERROR_INVALID_DATA,
        io::ErrorKind::WriteZero => ERROR_WRITE_FAULT,
        io::ErrorKind::Unsupported => ERROR_NOT_SUPPORTED,
        _ => ERROR_GEN_FAILURE,
    }
}

/// Consecutive device-lock timeouts on one port after which `StartDocPort`
/// prints without the lock.
pub const MAX_LOCK_TIMEOUTS: u32 = 2;

/// What `StartDocPort` does when it cannot take the device lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockFallback {
    /// Fail the call with this code; the spooler retries the job.
    Fail(u32),
    /// Print without the lock.
    PrintUnlocked,
}

/// Decide how to go on after the device lock could not be taken.
///
/// The lock is cooperative: it keeps the GUI and the CLI from interleaving
/// their output with a job, and any local user can open it (or create an
/// object with its name first). It must therefore never be able to stop
/// printing for good:
///
/// * a timeout means another program is using the printer; the job is
///   retried (`ERROR_BUSY`) until [`MAX_LOCK_TIMEOUTS`] consecutive attempts
///   on this port have timed out, and then printed without the lock (each
///   further attempt waits for the lock once more first);
/// * any other error (access denied, or the name is taken by an object of
///   another type) cannot go away by retrying, so the job is printed without
///   the lock straight away.
///
/// `timeouts` is the port's count of consecutive timeouts; it is updated
/// here and must be reset to 0 when the lock is taken.
pub fn lock_fallback(e: &io::Error, timeouts: &mut u32) -> LockFallback {
    if e.kind() != io::ErrorKind::TimedOut {
        return LockFallback::PrintUnlocked;
    }
    *timeouts = timeouts.saturating_add(1);
    if *timeouts >= MAX_LOCK_TIMEOUTS {
        LockFallback::PrintUnlocked
    } else {
        LockFallback::Fail(ERROR_BUSY)
    }
}

// ---------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------

/// Decode a UTF-16LE byte buffer (as passed in `XcvData` input) without
/// assuming any alignment. Stops at the first NUL.
pub fn decode_utf16_input(bytes: &[u8]) -> Result<String, u32> {
    if bytes.len() > MAX_XCV_INPUT || !bytes.len().is_multiple_of(2) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| u16::from_le_bytes(c))
        .take_while(|&u| u != 0)
        .collect();
    String::from_utf16(&units).map_err(|_| ERROR_INVALID_DATA)
}

/// UTF-16LE bytes of `s` with a terminating NUL.
pub fn encode_utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect()
}

// ---------------------------------------------------------------------------
// Port names and resolution
// ---------------------------------------------------------------------------

/// Every port to report: live devices first, then stored ports, without
/// duplicates. Registry key names are case-insensitive, so names that differ
/// only in case are one port (the live spelling wins). Malformed names are
/// dropped.
pub fn merge_port_names(
    live: impl IntoIterator<Item = String>,
    stored: impl IntoIterator<Item = String>,
) -> Vec<String> {
    let mut seen = BTreeMap::new();
    for name in live.into_iter().chain(stored) {
        if is_valid_port_name(&name) {
            seen.entry(name.to_ascii_lowercase()).or_insert(name);
        }
    }
    seen.into_values().collect()
}

/// Identities a port is known by, most specific first and without
/// duplicates: the one in the port name, the stored one, and the instance
/// of the device that currently has this port name (see
/// [`learn_identities`]).
pub fn port_identities(
    port_name: &str,
    stored: &PortConfig,
    live: Option<&UsbPrinter>,
) -> Vec<DeviceId> {
    let mut ids = Vec::new();
    for id in [
        identity_from_port_name(port_name),
        stored.identity.as_deref().and_then(parse_identity),
    ]
    .into_iter()
    .flatten()
    {
        let id = id.normalized();
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if let Some(p) = live {
        learn_identities(&mut ids, p);
    }
    ids
}

/// Add what was learned from `printer` (after a successful open) to `ids`.
///
/// Only the device's instance identity is learned, so a later flip from its
/// serial to its instance identity (a second unit with the same serial
/// appears) is tolerated. For a port known by serial, [`resolve`] accepts the
/// learned instance only from a device that reports one of the port's
/// serials, so while a device's 1284 query fails it is not found by a serial
/// port (the job waits and is retried) rather than risk printing on another
/// printer in the same USB socket. Serial identities are
/// never learned: a serial seen on an instance-identified port may be shared
/// by several units (that is why the port is instance-identified), and a
/// learned serial would later steer the port to whichever of them is
/// connected alone. An instance identity names a USB socket rather than a
/// printer, so [`resolve`] only accepts it for a device whose own serial does
/// not contradict the port.
pub fn learn_identities(ids: &mut Vec<DeviceId>, printer: &UsbPrinter) {
    let id = printer.instance_id();
    if !ids.contains(&id) {
        ids.push(id);
    }
}

/// The connected device that has `port_name` as its port name: an exact
/// match, or the name an earlier version gave the device's USB instance
/// (`ID-5_2a5d1e1_0_2` for `5&2a5d1e1&0&2`).
pub fn live_for_port<'a>(printers: &'a [UsbPrinter], port_name: &str) -> Option<&'a UsbPrinter> {
    printers
        .iter()
        .find(|p| p.port_name == port_name)
        .or_else(|| printers.iter().find(|p| p.is_legacy_port_name(port_name)))
}

/// For a port known by serial identities: true only when `printer` reports
/// one of those serials. A device reporting another serial, or none at all
/// (no SN field, or its 1284 query failed), may be a different printer even
/// if it sits in a USB socket (instance identity or device path) the port
/// has seen before, so it is not accepted. Duplicated serials count as
/// reported, since a unit's serial does not change when a twin appears.
/// Ports without serial identities accept any device.
fn serial_compatible(printer: &UsbPrinter, ids: &[DeviceId]) -> bool {
    let mut serials = ids
        .iter()
        .filter(|id| matches!(id, DeviceId::Serial(_)))
        .peekable();
    if serials.peek().is_none() {
        return true;
    }
    printer
        .serial_id()
        .is_some_and(|own| serials.any(|id| id.normalized() == own))
}

/// Find the device behind a port.
///
/// 1. A serial identity that exactly one connected device reports.
/// 2. An instance identity.
/// 3. The recorded device path, but only when the device there still carries
///    one of the port's identities (this picks the right unit when several
///    devices report the same serial).
/// 4. A device whose current port name is this port's name, or whose
///    instance gave this name in earlier versions.
///
/// For a port known by serial, steps 2 to 4 only accept a device that
/// reports one of its serials (see [`serial_compatible`]): instance
/// identities and device paths are
/// tied to the USB socket, not to the printer. The recorded path alone never
/// decides: after re-cabling it can name a different printer.
pub fn resolve<'a>(
    printers: &'a [UsbPrinter],
    port_name: &str,
    ids: &[DeviceId],
    pinned_path: Option<&str>,
) -> Option<&'a UsbPrinter> {
    let serials = ids.iter().filter(|id| matches!(id, DeviceId::Serial(_)));
    for id in serials {
        if let Some(p) = printers.iter().find(|p| p.matches_identity(id)) {
            return Some(p);
        }
    }
    let candidates = || printers.iter().filter(|p| serial_compatible(p, ids));
    let instances = ids.iter().filter(|id| matches!(id, DeviceId::Instance(_)));
    for id in instances {
        if let Some(p) = candidates().find(|p| p.matches_identity(id)) {
            return Some(p);
        }
    }
    if let Some(path) = pinned_path {
        let key = normalize_device_key(path);
        if let Some(p) = candidates().find(|p| normalize_device_key(&p.path) == key) {
            let carries = ids.iter().any(|id| {
                p.matches_identity(id) || p.serial_id().as_ref() == Some(&id.normalized())
            });
            if carries {
                return Some(p);
            }
        }
    }
    candidates()
        .find(|p| p.port_name == port_name)
        .or_else(|| candidates().find(|p| p.is_legacy_port_name(port_name)))
}

// ---------------------------------------------------------------------------
// EnumPorts
// ---------------------------------------------------------------------------

/// `PORT_INFO_1W`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PortInfo1W {
    pub name: *mut u16,
}

/// `PORT_INFO_2W`
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PortInfo2W {
    pub name: *mut u16,
    pub monitor_name: *mut u16,
    pub description: *mut u16,
    pub port_type: u32,
    pub reserved: u32,
}

pub const PORT_TYPE_WRITE: u32 = 0x1;
pub const PORT_TYPE_READ: u32 = 0x2;

/// Outcome of [`fill_port_info`].
#[derive(Debug, PartialEq, Eq)]
pub enum EnumResult {
    /// The entries were written: (bytes needed, entries).
    Filled(u32, u32),
    /// The buffer is too small (or absent): bytes needed.
    TooSmall(u32),
    /// The level is not 1 or 2.
    BadLevel,
    /// The result would not fit in a DWORD.
    TooLarge,
}

/// Lay out `PORT_INFO_1W`/`PORT_INFO_2W` entries followed by their strings
/// into `buf` (absolute pointers into `buf`, as the spooler expects). The
/// buffer may be unaligned: every store is unaligned.
pub fn fill_port_info(buf: Option<&mut [u8]>, names: &[String], level: u32) -> EnumResult {
    let entry_size = match level {
        1 => size_of::<PortInfo1W>(),
        2 => size_of::<PortInfo2W>(),
        _ => return EnumResult::BadLevel,
    };
    let mut strings: Vec<Vec<u16>> = Vec::new();
    for name in names {
        strings.push(name.encode_utf16().chain(Some(0)).collect());
        if level == 2 {
            strings.push(MONITOR_NAME.encode_utf16().chain(Some(0)).collect());
            strings.push(PORT_DESCRIPTION.encode_utf16().chain(Some(0)).collect());
        }
    }
    let Some(header) = names.len().checked_mul(entry_size) else {
        return EnumResult::TooLarge;
    };
    let strings_bytes = strings
        .iter()
        .try_fold(0usize, |acc, s| acc.checked_add(s.len().checked_mul(2)?));
    let Some(needed) = strings_bytes.and_then(|s| header.checked_add(s)) else {
        return EnumResult::TooLarge;
    };
    let (Ok(needed32), Ok(count32)) = (u32::try_from(needed), u32::try_from(names.len())) else {
        return EnumResult::TooLarge;
    };
    let buf = match buf {
        Some(buf) if buf.len() >= needed => buf,
        _ => return EnumResult::TooSmall(needed32),
    };

    // Only the raw pointer is used from here on, so the pointers handed to
    // the spooler all derive from it.
    let base = buf.as_mut_ptr();
    let mut cursor = header;
    let mut next = strings.iter();
    let mut put_string = |cursor: &mut usize| -> *mut u16 {
        let s = next.next().expect("one string per field");
        let bytes = s.len() * 2;
        debug_assert!(*cursor + bytes <= needed);
        // SAFETY: the strings occupy exactly `header..needed`, which is
        // inside the buffer (`needed <= buf.len()`); `u16` source and a
        // byte-wise copy, so no alignment is required.
        let at = unsafe {
            let at = base.add(*cursor);
            std::ptr::copy_nonoverlapping(s.as_ptr().cast::<u8>(), at, bytes);
            at
        };
        *cursor += bytes;
        at.cast::<u16>()
    };
    for i in 0..names.len() {
        let name = put_string(&mut cursor);
        // SAFETY: `i * entry_size + entry_size <= header <= needed <=
        // buf.len()`; unaligned stores because the spooler's buffer may be
        // unaligned.
        unsafe {
            let at = base.add(i * entry_size);
            if level == 1 {
                at.cast::<PortInfo1W>().write_unaligned(PortInfo1W { name });
            } else {
                let monitor_name = put_string(&mut cursor);
                let description = put_string(&mut cursor);
                at.cast::<PortInfo2W>().write_unaligned(PortInfo2W {
                    name,
                    monitor_name,
                    description,
                    port_type: PORT_TYPE_READ | PORT_TYPE_WRITE,
                    reserved: 0,
                });
            }
        }
    }
    EnumResult::Filled(needed32, count32)
}

// ---------------------------------------------------------------------------
// XcvData
// ---------------------------------------------------------------------------

/// What an Xcv handle was opened on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XcvScope {
    /// `,XcvMonitor RongtaUSB Printer Monitor`
    Monitor,
    /// `,XcvPort <port>`
    Port(String),
}

/// State of one Xcv handle.
#[derive(Debug)]
pub struct XcvContext {
    pub scope: XcvScope,
    pub granted_access: u32,
}

impl XcvContext {
    /// Validate the object name of `XcvOpenPort`. `None` (or the monitor
    /// name) opens the monitor itself; anything else must be a well-formed
    /// RongtaUSB port name.
    pub fn open(object: Option<&str>, granted_access: u32) -> Result<Self, u32> {
        let scope = match object {
            None | Some("") => XcvScope::Monitor,
            Some(name) if name == MONITOR_NAME => XcvScope::Monitor,
            Some(name) if is_valid_port_name(name) => XcvScope::Port(name.to_string()),
            Some(_) => return Err(ERROR_INVALID_NAME),
        };
        Ok(XcvContext {
            scope,
            granted_access,
        })
    }

    fn is_admin(&self) -> bool {
        self.granted_access & SERVER_ACCESS_ADMINISTER != 0
    }

    fn require_admin(&self) -> Result<(), u32> {
        if self.is_admin() {
            Ok(())
        } else {
            Err(ERROR_ACCESS_DENIED)
        }
    }

    fn port(&self) -> Result<&str, u32> {
        match &self.scope {
            XcvScope::Port(p) => Ok(p),
            XcvScope::Monitor => Err(ERROR_INVALID_PARAMETER),
        }
    }
}

/// Port configuration storage used by the Xcv handler (the registry on
/// Windows, a map in tests).
pub trait PortStore {
    fn load_port(&self, port: &str) -> PortConfig;
    fn save_port(&mut self, port: &str, config: &PortConfig) -> io::Result<()>;
    fn has_port(&self, port: &str) -> bool;
    fn delete_port(&mut self, port: &str) -> io::Result<()>;
    fn load_setting(&self, port: &str, id: &str) -> Option<String>;
    fn list_settings(&self, port: &str) -> Vec<(String, String)>;
    fn save_setting(&mut self, port: &str, id: &str, value: &str) -> io::Result<()>;
    /// Currently connected printers (may be empty on error).
    fn live_printers(&self) -> Vec<UsbPrinter>;
}

fn store_error(e: &io::Error) -> u32 {
    if e.kind() == io::ErrorKind::InvalidInput {
        ERROR_INVALID_DATA
    } else {
        io_error_code(e)
    }
}

fn setting_error(e: &SettingError) -> u32 {
    match e {
        SettingError::Unknown(_) => ERROR_INVALID_PARAMETER,
        SettingError::Secret(_) => ERROR_ACCESS_DENIED,
        SettingError::Invalid(_) => ERROR_INVALID_DATA,
    }
}

/// Configuration for a new port: the stored one, completed with the
/// identity and path of the connected device that has this port name.
fn new_port_config(store: &dyn PortStore, port: &str) -> PortConfig {
    let mut config = store.load_port(port);
    if let Some(printer) = store
        .live_printers()
        .into_iter()
        .find(|p| p.port_name == port)
    {
        config.identity = Some(printer.id.to_string());
        config.device_path = Some(printer.path);
    } else if config.identity.is_none() {
        config.identity = identity_from_port_name(port).map(|id| id.to_string());
    }
    config
}

/// Handle one `XcvData` command. Returns the output bytes or a Win32 error.
///
/// A non-empty input means "set"; every set (and `AddPort`/`DeletePort`)
/// requires `SERVER_ACCESS_ADMINISTER`. Secret settings are neither stored
/// nor returned.
///
/// Monitor and port scope:
/// * `MonitorUI`: no UI DLL is shipped, always `ERROR_INVALID_PARAMETER`.
/// * `PortIsValid` (input: port name): `ERROR_INVALID_NAME` unless the name
///   is a well-formed RongtaUSB port name.
/// * `AddPort` (input: port name): stores the port (`ERROR_ALREADY_EXISTS`
///   if it is stored already).
/// * `DeletePort` (input: port name): removes the stored port
///   (`ERROR_UNKNOWN_PORT` if it is not stored).
///
/// Port scope only:
/// * `DevicePath`, `Identity`, `Timeout`: read, or set with input.
/// * `PortSettings`: all stored settings as `id=value` lines, or set every
///   line of the input (all lines are validated before anything is stored;
///   secret ids are skipped).
/// * any setting id from `rongta-settings`: read, or set with input.
pub fn handle_xcv(
    ctx: &XcvContext,
    command: &str,
    input: &[u8],
    store: &mut dyn PortStore,
) -> Result<Vec<u8>, u32> {
    let has_input = !input.is_empty();
    match command {
        "MonitorUI" => Err(ERROR_INVALID_PARAMETER),
        "PortIsValid" => {
            let name = decode_utf16_input(input)?;
            if is_valid_port_name(&name) {
                Ok(Vec::new())
            } else {
                Err(ERROR_INVALID_NAME)
            }
        }
        "AddPort" => {
            ctx.require_admin()?;
            let name = decode_utf16_input(input)?;
            if !is_valid_port_name(&name) {
                return Err(ERROR_INVALID_NAME);
            }
            if store.has_port(&name) {
                return Err(ERROR_ALREADY_EXISTS);
            }
            let config = new_port_config(store, &name);
            store
                .save_port(&name, &config)
                .map(|()| Vec::new())
                .map_err(|e| store_error(&e))
        }
        "DeletePort" => {
            ctx.require_admin()?;
            let name = decode_utf16_input(input)?;
            if !is_valid_port_name(&name) {
                return Err(ERROR_INVALID_NAME);
            }
            match store.delete_port(&name) {
                Ok(()) => Ok(Vec::new()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Err(ERROR_UNKNOWN_PORT),
                Err(e) => Err(store_error(&e)),
            }
        }
        "DevicePath" => {
            let port = ctx.port()?;
            if has_input {
                ctx.require_admin()?;
                let path = decode_utf16_input(input)?;
                if !is_valid_device_path(&path) {
                    return Err(ERROR_INVALID_DATA);
                }
                let config = PortConfig {
                    device_path: Some(path),
                    ..PortConfig::default()
                };
                return store
                    .save_port(port, &config)
                    .map(|()| Vec::new())
                    .map_err(|e| store_error(&e));
            }
            Ok(encode_utf16z(
                &store.load_port(port).device_path.unwrap_or_default(),
            ))
        }
        "Identity" => {
            let port = ctx.port()?;
            if has_input {
                ctx.require_admin()?;
                let text = decode_utf16_input(input)?;
                let id = text.parse::<DeviceId>().map_err(|_| ERROR_INVALID_DATA)?;
                let config = PortConfig {
                    identity: Some(id.to_string()),
                    ..PortConfig::default()
                };
                return store
                    .save_port(port, &config)
                    .map(|()| Vec::new())
                    .map_err(|e| store_error(&e));
            }
            Ok(encode_utf16z(
                &store.load_port(port).identity.unwrap_or_default(),
            ))
        }
        "Timeout" => {
            let port = ctx.port()?;
            if has_input {
                ctx.require_admin()?;
                let text = decode_utf16_input(input)?;
                let ms: u32 = text.trim().parse().map_err(|_| ERROR_INVALID_DATA)?;
                if !(MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS).contains(&ms) {
                    return Err(ERROR_INVALID_DATA);
                }
                let config = PortConfig {
                    timeout_ms: Some(ms),
                    ..PortConfig::default()
                };
                return store
                    .save_port(port, &config)
                    .map(|()| Vec::new())
                    .map_err(|e| store_error(&e));
            }
            Ok(encode_utf16z(
                &store.load_port(port).effective_timeout_ms().to_string(),
            ))
        }
        "PortSettings" => {
            let port = ctx.port()?;
            if has_input {
                ctx.require_admin()?;
                let text = decode_utf16_input(input)?;
                let mut values = Vec::new();
                for line in text.lines() {
                    let line = line.strip_suffix('\r').unwrap_or(line);
                    if line.trim().is_empty() {
                        continue;
                    }
                    let (id, value) = line.split_once('=').ok_or(ERROR_INVALID_DATA)?;
                    let id = id.trim();
                    match canonical_setting(id, value) {
                        Ok(canonical) => values.push((id.to_string(), canonical)),
                        // Secrets are never stored; skip them so a full
                        // settings dump can be sent unchanged.
                        Err(SettingError::Secret(_)) => {}
                        Err(e) => return Err(setting_error(&e)),
                    }
                }
                for (id, value) in values {
                    store
                        .save_setting(port, &id, &value)
                        .map_err(|e| store_error(&e))?;
                }
                return Ok(Vec::new());
            }
            let text = store
                .list_settings(port)
                .into_iter()
                .filter(|(id, _)| !rongta_settings::is_secret(id))
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("\n");
            Ok(encode_utf16z(&text))
        }
        id => {
            let def = rongta_settings::def(id).ok_or(ERROR_INVALID_PARAMETER)?;
            if def.is_secret() {
                return Err(ERROR_ACCESS_DENIED);
            }
            let port = ctx.port()?;
            if has_input {
                ctx.require_admin()?;
                let value = decode_utf16_input(input)?;
                let canonical = canonical_setting(id, &value).map_err(|e| setting_error(&e))?;
                return store
                    .save_setting(port, id, &canonical)
                    .map(|()| Vec::new())
                    .map_err(|e| store_error(&e));
            }
            Ok(encode_utf16z(
                &store.load_setting(port, id).unwrap_or_default(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::Ieee1284Id;
    use std::collections::HashMap;

    fn printer(serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("MFG:Rongta;SN:{s};")));
        UsbPrinter::new(
            format!(
                r"\\?\usb#vid_0dd4&pid_0285#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance.to_string(),
            0x0dd4,
            0x0285,
            id.as_ref(),
        )
    }

    /// Mirror of rongta-usb's conflict resolution for test fixtures.
    fn with_conflicts(mut list: Vec<UsbPrinter>) -> Vec<UsbPrinter> {
        let serials: Vec<_> = list.iter().map(|p| p.serial_id()).collect();
        for p in &mut list {
            let sid = p.serial_id();
            let n = serials
                .iter()
                .filter(|s| sid.is_some() && **s == sid)
                .count();
            if n > 1 {
                p.serial_conflict = true;
                p.id = p.instance_id();
                p.port_name = p.id.port_name();
            }
        }
        list
    }

    #[test]
    fn handle_table_rejects_unknown_and_closed_handles() {
        let table: HandleTable<u32> = HandleTable::new();
        let h = table.insert(7);
        assert_ne!(h, 0);
        assert_eq!(*table.get(h).unwrap(), 7);
        assert!(table.get(h + 1).is_none());
        let held = table.get(h).unwrap();
        assert!(table.remove(h).is_some());
        assert!(table.get(h).is_none());
        assert!(table.remove(h).is_none());
        // The object stays alive for a thread still using it.
        assert_eq!(*held, 7);
    }

    #[test]
    fn utf16_input_is_decoded_safely() {
        assert_eq!(decode_utf16_input(&encode_utf16z("abc")).unwrap(), "abc");
        assert_eq!(decode_utf16_input(&[]).unwrap(), "");
        // Unaligned slice.
        let mut buf = vec![0u8];
        buf.extend(encode_utf16z("xy"));
        assert_eq!(decode_utf16_input(&buf[1..]).unwrap(), "xy");
        assert_eq!(decode_utf16_input(b"a"), Err(ERROR_INVALID_PARAMETER));
        assert_eq!(
            decode_utf16_input(&vec![b'a'; MAX_XCV_INPUT + 2]),
            Err(ERROR_INVALID_PARAMETER)
        );
        // Lone surrogate.
        assert_eq!(decode_utf16_input(&[0x00, 0xD8]), Err(ERROR_INVALID_DATA));
    }

    #[test]
    fn io_errors_map_to_win32_codes() {
        assert_eq!(io_error_code(&io::Error::from_raw_os_error(32)), 32);
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::NotFound)),
            ERROR_DEVICE_NOT_CONNECTED
        );
        assert_eq!(
            io_error_code(&io::Error::from(io::ErrorKind::TimedOut)),
            ERROR_SEM_TIMEOUT
        );
        assert_eq!(io_error_code(&io::Error::other("x")), ERROR_GEN_FAILURE);
    }

    #[test]
    fn handle_values_are_never_reused() {
        let table: HandleTable<u32> = HandleTable::new();
        let other: HandleTable<u32> = HandleTable::new();
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..1000 {
            let h = table.insert(i);
            assert!(seen.insert(h), "handle {h:#x} reused");
            assert!(table.remove(h).is_some());
            // A closed handle stays invalid, also in another table.
            assert!(table.get(h).is_none());
            let o = other.insert(i);
            assert!(seen.insert(o), "handle {o:#x} reused across tables");
            assert!(table.get(o).is_none());
        }
    }

    #[test]
    fn lock_timeouts_eventually_print_unlocked() {
        let timeout = io::Error::from(io::ErrorKind::TimedOut);
        let mut n = 0;
        assert_eq!(
            lock_fallback(&timeout, &mut n),
            LockFallback::Fail(ERROR_BUSY)
        );
        for _ in 0..3 {
            assert_eq!(lock_fallback(&timeout, &mut n), LockFallback::PrintUnlocked);
        }
        // A squatted name (wrong DACL or object type) never resolves itself.
        let mut n = 0;
        for code in [5, 6] {
            assert_eq!(
                lock_fallback(&io::Error::from_raw_os_error(code), &mut n),
                LockFallback::PrintUnlocked
            );
        }
        assert_eq!(n, 0);
    }

    #[test]
    fn port_names_merge_case_insensitively() {
        let live = vec!["RongtaUSB PORT:SN-ABC".to_string()];
        let stored = vec![
            "RongtaUSB PORT:sn-abc".to_string(),
            "RongtaUSB PORT:SN-OTHER".to_string(),
            r"RongtaUSB PORT:SN-1\x".to_string(),
            "Settings".to_string(),
        ];
        let names = merge_port_names(live, stored);
        assert_eq!(
            names,
            vec!["RongtaUSB PORT:SN-ABC", "RongtaUSB PORT:SN-OTHER"]
        );
    }

    #[test]
    fn serial_beats_pinned_path_after_recabling() {
        // Cables swapped: printer A is now where B used to be.
        let printers = vec![
            printer(Some("A0001"), "5&1&0&2"),
            printer(Some("A0002"), "5&1&0&1"),
        ];
        let port_a = DeviceId::serial("A0001").port_name();
        let stale_path = printer(None, "5&1&0&1").path; // A's old socket
        let ids = port_identities(&port_a, &PortConfig::default(), None);
        let found = resolve(&printers, &port_a, &ids, Some(&stale_path)).unwrap();
        assert_eq!(found.serial.as_deref(), Some("A0001"));
    }

    #[test]
    fn pinned_path_must_carry_the_identity() {
        let printers = vec![printer(Some("B"), "5&1&0&1")];
        let port_a = DeviceId::serial("A").port_name();
        let ids = port_identities(&port_a, &PortConfig::default(), None);
        assert!(resolve(&printers, &port_a, &ids, Some(&printers[0].path)).is_none());
    }

    #[test]
    fn duplicate_serials_use_the_pinned_path() {
        let printers = with_conflicts(vec![
            printer(Some("SAME"), "5&1&0&1"),
            printer(Some("SAME"), "5&1&0&2"),
        ]);
        assert!(printers.iter().all(|p| p.serial_conflict));
        let port = DeviceId::serial("SAME").port_name();
        let ids = port_identities(&port, &PortConfig::default(), None);
        let pinned = printers[1].path.to_ascii_uppercase();
        let found = resolve(&printers, &port, &ids, Some(&pinned)).unwrap();
        assert_eq!(found.instance, "5&1&0&2");
        // Without a path the port is ambiguous and not resolved.
        assert!(resolve(&printers, &port, &ids, None).is_none());
    }

    #[test]
    fn learned_instance_survives_serial_flip() {
        let one = vec![printer(Some("X"), "5&1&0&1")];
        let port = one[0].port_name.clone();
        let mut ids = port_identities(&port, &PortConfig::default(), Some(&one[0]));
        let first = resolve(&one, &port, &ids, None).unwrap().clone();
        learn_identities(&mut ids, &first);
        // A second unit with the same serial appears: both flip to instance.
        let two = with_conflicts(vec![
            printer(Some("X"), "5&1&0&1"),
            printer(Some("X"), "5&1&0&9"),
        ]);
        let found = resolve(&two, &port, &ids, None).unwrap();
        assert_eq!(found.instance, "5&1&0&1");
    }

    #[test]
    fn instance_ports_and_legacy_identities_resolve() {
        let printers = vec![printer(None, "5&2a5d1e1&0&2")];
        let port = printers[0].port_name.clone();
        let ids = port_identities(&port, &PortConfig::default(), None);
        assert!(resolve(&printers, &port, &ids, None).is_some());

        // Legacy port name with '_' and a raw stored identity.
        let legacy = "RongtaUSB PORT:ID-5_2a5d1e1_0_2";
        let stored = PortConfig {
            identity: Some("5&2a5d1e1&0&2".into()),
            ..Default::default()
        };
        let ids = port_identities(legacy, &stored, None);
        assert!(resolve(&printers, legacy, &ids, None).is_some());
    }

    #[test]
    fn learned_instance_does_not_reach_another_printer_in_the_socket() {
        // Port for printer A learned A's USB socket.
        let a = vec![printer(Some("A"), "5&1&0&1")];
        let port = a[0].port_name.clone();
        let mut ids = port_identities(&port, &PortConfig::default(), Some(&a[0]));
        let first = resolve(&a, &port, &ids, Some(&a[0].path)).unwrap().clone();
        learn_identities(&mut ids, &first);
        // A is gone; printer B sits in the same socket (same instance and
        // device path, as for devices without a USB serial number).
        let b = vec![printer(Some("B"), "5&1&0&1")];
        assert!(resolve(&b, &port, &ids, Some(&a[0].path)).is_none());
        // Nor when B's serial is shared with another unit.
        let twins = with_conflicts(vec![
            printer(Some("B"), "5&1&0&1"),
            printer(Some("B"), "5&1&0&7"),
        ]);
        assert!(resolve(&twins, &port, &ids, Some(&a[0].path)).is_none());
        // Nor a unit in A's socket that reports no serial at all: it may be
        // another printer whose firmware sends no SN field (or whose 1284
        // query failed), so the port waits for a device that proves it is A.
        let silent = vec![printer(None, "5&1&0&1")];
        assert!(resolve(&silent, &port, &ids, None).is_none());
        assert!(resolve(&silent, &port, &ids, Some(&a[0].path)).is_none());
        // A itself, back with its serial, is found again.
        assert!(resolve(&a, &port, &ids, Some(&a[0].path)).is_some());
    }

    #[test]
    fn instance_port_accepts_a_device_without_serial() {
        // Ports without a serial identity are not restricted by serials.
        let printers = vec![printer(None, "5&1&0&3")];
        let port = printers[0].port_name.clone();
        let mut ids = port_identities(&port, &PortConfig::default(), Some(&printers[0]));
        learn_identities(&mut ids, &printers[0]);
        assert!(resolve(&printers, &port, &ids, None).is_some());
    }

    #[test]
    fn shared_serial_is_never_learned_by_an_instance_port() {
        // A and B report the same serial; A's queue uses A's instance port.
        let both = with_conflicts(vec![
            printer(Some("X"), "5&1&0&1"),
            printer(Some("X"), "5&1&0&2"),
        ]);
        let port_a = both[0].port_name.clone();
        assert!(port_a.contains("ID-"));
        let mut ids = port_identities(&port_a, &PortConfig::default(), Some(&both[0]));
        let found = resolve(&both, &port_a, &ids, Some(&both[0].path)).unwrap();
        assert_eq!(found.instance, "5&1&0&1");
        let found = found.clone();
        learn_identities(&mut ids, &found);
        // A alone: no conflict any more, still found by its instance.
        let a_alone = vec![printer(Some("X"), "5&1&0&1")];
        let found = resolve(&a_alone, &port_a, &ids, Some(&both[0].path)).unwrap();
        assert_eq!(found.instance, "5&1&0&1");
        let found = found.clone();
        learn_identities(&mut ids, &found);
        assert!(ids.iter().all(|id| matches!(id, DeviceId::Instance(_))));
        // B alone must never receive A's jobs.
        let b_alone = vec![printer(Some("X"), "5&1&0&2")];
        assert!(resolve(&b_alone, &port_a, &ids, Some(&both[0].path)).is_none());
    }

    #[test]
    fn legacy_port_without_stored_identity_resolves() {
        // Name written by earlier versions, no Identity value stored, and
        // the device now reports a serial (so its current name is SN-...).
        let printers = vec![printer(Some("S1"), "5&2a5d1e1&0&2")];
        let legacy = "RongtaUSB PORT:ID-5_2a5d1e1_0_2";
        assert_eq!(
            live_for_port(&printers, legacy).map(|p| p.instance.as_str()),
            Some("5&2a5d1e1&0&2")
        );
        let mut ids = port_identities(legacy, &PortConfig::default(), None);
        let found = resolve(&printers, legacy, &ids, None).unwrap().clone();
        assert_eq!(found.instance, "5&2a5d1e1&0&2");
        learn_identities(&mut ids, &found);
        assert!(ids.contains(&DeviceId::instance("5&2a5d1e1&0&2")));
        // Case differences in the stored key name do not matter.
        assert!(resolve(&printers, "RongtaUSB PORT:ID-5_2A5D1E1_0_2", &[], None).is_some());
        // Another socket's legacy name does not match.
        assert!(resolve(&printers, "RongtaUSB PORT:ID-5_2a5d1e1_0_3", &[], None).is_none());
    }

    #[test]
    fn port_info_layout_level_2() {
        let names = vec![
            "RongtaUSB PORT:SN-1".to_string(),
            "RongtaUSB PORT:SN-2".to_string(),
        ];
        let EnumResult::TooSmall(needed) = fill_port_info(None, &names, 2) else {
            panic!("expected size query");
        };
        let mut storage = vec![0u8; needed as usize + 1];
        // Deliberately unaligned buffer.
        let buf = &mut storage[1..];
        assert_eq!(
            fill_port_info(Some(&mut buf[..needed as usize - 1]), &names, 2),
            EnumResult::TooSmall(needed)
        );
        assert_eq!(
            fill_port_info(Some(buf), &names, 2),
            EnumResult::Filled(needed, 2)
        );
        let read_str = |p: *mut u16| -> String {
            let mut out = Vec::new();
            let mut i = 0;
            loop {
                // SAFETY: the pointer was produced into `storage`.
                let u = unsafe { p.add(i).read_unaligned() };
                if u == 0 {
                    break;
                }
                out.push(u);
                i += 1;
            }
            String::from_utf16(&out).unwrap()
        };
        for (i, name) in names.iter().enumerate() {
            // SAFETY: entries were written at these offsets.
            let info = unsafe {
                storage[1..]
                    .as_ptr()
                    .add(i * size_of::<PortInfo2W>())
                    .cast::<PortInfo2W>()
                    .read_unaligned()
            };
            assert_eq!(&read_str(info.name), name);
            assert_eq!(read_str(info.monitor_name), MONITOR_NAME);
            assert_eq!(read_str(info.description), PORT_DESCRIPTION);
            assert_eq!(info.port_type, PORT_TYPE_READ | PORT_TYPE_WRITE);
        }
        assert_eq!(fill_port_info(None, &names, 3), EnumResult::BadLevel);
        assert!(matches!(
            fill_port_info(Some(&mut []), &[], 1),
            EnumResult::Filled(0, 0)
        ));
    }

    #[derive(Default)]
    struct MemStore {
        ports: HashMap<String, PortConfig>,
        settings: HashMap<(String, String), String>,
        live: Vec<UsbPrinter>,
    }

    impl PortStore for MemStore {
        fn load_port(&self, port: &str) -> PortConfig {
            self.ports.get(port).cloned().unwrap_or_default()
        }
        fn save_port(&mut self, port: &str, config: &PortConfig) -> io::Result<()> {
            let entry = self.ports.entry(port.to_string()).or_default();
            if config.identity.is_some() {
                entry.identity = config.identity.clone();
            }
            if config.device_path.is_some() {
                entry.device_path = config.device_path.clone();
            }
            if config.timeout_ms.is_some() {
                entry.timeout_ms = config.timeout_ms;
            }
            Ok(())
        }
        fn has_port(&self, port: &str) -> bool {
            self.ports.contains_key(port)
        }
        fn delete_port(&mut self, port: &str) -> io::Result<()> {
            self.ports
                .remove(port)
                .map(|_| ())
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))
        }
        fn load_setting(&self, port: &str, id: &str) -> Option<String> {
            self.settings.get(&(port.into(), id.into())).cloned()
        }
        fn list_settings(&self, port: &str) -> Vec<(String, String)> {
            let mut v: Vec<_> = self
                .settings
                .iter()
                .filter(|((p, _), _)| p == port)
                .map(|((_, k), v)| (k.clone(), v.clone()))
                .collect();
            v.sort();
            v
        }
        fn save_setting(&mut self, port: &str, id: &str, value: &str) -> io::Result<()> {
            assert!(!rongta_settings::is_secret(id), "secret reached the store");
            self.settings.insert((port.into(), id.into()), value.into());
            Ok(())
        }
        fn live_printers(&self) -> Vec<UsbPrinter> {
            self.live.clone()
        }
    }

    const PORT: &str = "RongtaUSB PORT:SN-1";

    fn xcv(admin: bool) -> XcvContext {
        XcvContext::open(Some(PORT), if admin { SERVER_ACCESS_ADMINISTER } else { 0 }).unwrap()
    }

    fn toggle_id() -> &'static str {
        rongta_settings::SETTING_DEFS
            .iter()
            .find(|d| matches!(d.kind, rongta_settings::Kind::Toggle))
            .unwrap()
            .id
    }

    fn secret_id() -> &'static str {
        rongta_settings::SETTING_DEFS
            .iter()
            .find(|d| d.is_secret())
            .unwrap()
            .id
    }

    #[test]
    fn xcv_open_validates_the_object() {
        assert_eq!(XcvContext::open(None, 0).unwrap().scope, XcvScope::Monitor);
        assert_eq!(
            XcvContext::open(Some(MONITOR_NAME), 0).unwrap().scope,
            XcvScope::Monitor
        );
        assert_eq!(
            XcvContext::open(Some(PORT), 0).unwrap().scope,
            XcvScope::Port(PORT.into())
        );
        for bad in [
            "LPT1:",
            r"RongtaUSB PORT:SN-1\Settings",
            "RongtaUSB PORT:",
            "x",
        ] {
            assert_eq!(
                XcvContext::open(Some(bad), 1).unwrap_err(),
                ERROR_INVALID_NAME
            );
        }
    }

    #[test]
    fn xcv_writes_need_administer_access() {
        let mut store = MemStore::default();
        let user = xcv(false);
        let path = encode_utf16z(r"\\?\usb#vid_0dd4&pid_0285#5&1&0&2#{x}");
        assert_eq!(
            handle_xcv(&user, "DevicePath", &path, &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        let line = encode_utf16z(&format!("{}=1", toggle_id()));
        assert_eq!(
            handle_xcv(&user, "PortSettings", &line, &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            handle_xcv(&user, toggle_id(), &encode_utf16z("1"), &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        let monitor = XcvContext::open(None, 0).unwrap();
        assert_eq!(
            handle_xcv(&monitor, "AddPort", &encode_utf16z(PORT), &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            handle_xcv(&monitor, "DeletePort", &encode_utf16z(PORT), &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        assert!(store.ports.is_empty() && store.settings.is_empty());
        // Reads stay available.
        assert!(handle_xcv(&user, "DevicePath", &[], &mut store).is_ok());
        assert!(handle_xcv(&user, "PortSettings", &[], &mut store).is_ok());

        let admin = xcv(true);
        assert_eq!(
            handle_xcv(&admin, "DevicePath", &path, &mut store),
            Ok(vec![])
        );
        assert_eq!(
            handle_xcv(&admin, "DevicePath", &[], &mut store).unwrap(),
            path
        );
    }

    #[test]
    fn xcv_validates_values() {
        let mut store = MemStore::default();
        let admin = xcv(true);
        assert_eq!(
            handle_xcv(&admin, "DevicePath", &encode_utf16z(r"C:\evil"), &mut store),
            Err(ERROR_INVALID_DATA)
        );
        assert_eq!(
            handle_xcv(&admin, toggle_id(), &encode_utf16z("perhaps"), &mut store),
            Err(ERROR_INVALID_DATA)
        );
        assert_eq!(
            handle_xcv(&admin, "Timeout", &encode_utf16z("0"), &mut store),
            Err(ERROR_INVALID_DATA)
        );
        assert_eq!(
            handle_xcv(&admin, "Timeout", &encode_utf16z("5000"), &mut store),
            Ok(vec![])
        );
        assert_eq!(store.ports[PORT].timeout_ms, Some(5000));
        // One bad line rejects the whole batch.
        let batch = encode_utf16z(&format!("{}=1\nbogus=1", toggle_id()));
        assert_eq!(
            handle_xcv(&admin, "PortSettings", &batch, &mut store),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert!(store.settings.is_empty());
        assert_eq!(
            handle_xcv(&admin, "NoSuchCommand", &[], &mut store),
            Err(ERROR_INVALID_PARAMETER)
        );
        assert_eq!(
            handle_xcv(&admin, "MonitorUI", &[], &mut store),
            Err(ERROR_INVALID_PARAMETER)
        );
        // Port commands need a port handle.
        let monitor = XcvContext::open(None, SERVER_ACCESS_ADMINISTER).unwrap();
        assert_eq!(
            handle_xcv(&monitor, "DevicePath", &[], &mut store),
            Err(ERROR_INVALID_PARAMETER)
        );
    }

    #[test]
    fn xcv_never_stores_or_returns_secrets() {
        let mut store = MemStore::default();
        let admin = xcv(true);
        let secret = secret_id();
        assert_eq!(
            handle_xcv(&admin, secret, &encode_utf16z("hunter22"), &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        assert_eq!(
            handle_xcv(&admin, secret, &[], &mut store),
            Err(ERROR_ACCESS_DENIED)
        );
        let batch = encode_utf16z(&format!("{}=on\r\n{secret}=hunter22\n", toggle_id()));
        assert_eq!(
            handle_xcv(&admin, "PortSettings", &batch, &mut store),
            Ok(vec![])
        );
        assert_eq!(store.settings.len(), 1);
        // Even a stale secret in the store is not returned.
        store
            .settings
            .insert((PORT.into(), secret.into()), "old".into());
        let out = handle_xcv(&admin, "PortSettings", &[], &mut store).unwrap();
        let text = decode_utf16_input(&out).unwrap();
        assert_eq!(text, format!("{}=1", toggle_id()));
    }

    #[test]
    fn xcv_add_and_delete_port() {
        let mut store = MemStore::default();
        let live = printer(Some("1"), "5&1&0&2");
        store.live.push(live.clone());
        let monitor = XcvContext::open(None, SERVER_ACCESS_ADMINISTER).unwrap();
        assert_eq!(
            handle_xcv(&monitor, "PortIsValid", &encode_utf16z("LPT1:"), &mut store),
            Err(ERROR_INVALID_NAME)
        );
        assert_eq!(
            handle_xcv(&monitor, "PortIsValid", &encode_utf16z(PORT), &mut store),
            Ok(vec![])
        );
        assert_eq!(
            handle_xcv(&monitor, "AddPort", &encode_utf16z(PORT), &mut store),
            Ok(vec![])
        );
        assert_eq!(
            store.ports[PORT].device_path.as_deref(),
            Some(live.path.as_str())
        );
        assert_eq!(store.ports[PORT].identity.as_deref(), Some("serial:1"));
        assert_eq!(
            handle_xcv(&monitor, "AddPort", &encode_utf16z(PORT), &mut store),
            Err(ERROR_ALREADY_EXISTS)
        );
        assert_eq!(
            handle_xcv(&monitor, "DeletePort", &encode_utf16z(PORT), &mut store),
            Ok(vec![])
        );
        assert_eq!(
            handle_xcv(&monitor, "DeletePort", &encode_utf16z(PORT), &mut store),
            Err(ERROR_UNKNOWN_PORT)
        );
    }
}
