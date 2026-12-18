//! Port monitor callbacks and port contexts.

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::time::Duration;

use rongta_usb::{enumerate, Connection, DeviceId, Transport, PORT_PREFIX};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    SetLastError, ERROR_ACCESS_DENIED, ERROR_DEVICE_NOT_CONNECTED, ERROR_INSUFFICIENT_BUFFER,
    ERROR_INVALID_LEVEL, ERROR_INVALID_PARAMETER, FALSE, HANDLE, TRUE,
};

use crate::monitor::{
    AddPortExFn, ClosePortFn, ConfigurePortFn, DeletePortFn, EndDocPortFn, EnumPortsFn, Monitor2,
    OpenPortFn, ReadPortFn, SetPortTimeOutsFn, ShutdownFn, StartDocPortFn, WritePortFn,
    XcvClosePortFn, XcvDataPortFn, XcvOpenPortFn,
};
use crate::registry::{self, PortConfig};

/// Name shown as the port's monitor.
pub const MONITOR_NAME: &str = "RongtaUSB Printer Monitor";
/// Port description shown by the spooler UI.
pub const PORT_DESCRIPTION: &str = "Rongta USB Printer Port";

const DEFAULT_TIMEOUT_MS: u32 = 3000;

/// `PORT_INFO_1W`
#[repr(C)]
struct PortInfo1W {
    name: *mut u16,
}

/// `PORT_INFO_2W`
#[repr(C)]
struct PortInfo2W {
    name: *mut u16,
    monitor_name: *mut u16,
    description: *mut u16,
    port_type: u32,
    reserved: u32,
}

const PORT_TYPE_READ: u32 = 0x2;
const PORT_TYPE_WRITE: u32 = 0x1;

/// Per-port state owned by one open port handle.
struct PortContext {
    port_name: String,
    identity: Option<DeviceId>,
    device_path: Option<String>,
    timeout: Duration,
    conn: Option<Connection>,
}

/// Per-XCV-handle state.
struct XcvContext {
    port_name: String,
}

/// Monitor instance returned by `InitializePrintMonitor2`.
pub struct Monitor {
    pub m2: Monitor2,
}

impl Monitor {
    pub fn create() -> Option<Self> {
        Some(Monitor {
            m2: Monitor2 {
                cb_size: std::mem::size_of::<Monitor2>() as u32,
                pfn_enum_ports: Some(enum_ports as EnumPortsFn),
                pfn_open_port: Some(open_port as OpenPortFn),
                pfn_open_port_ex: None,
                pfn_start_doc_port: Some(start_doc_port as StartDocPortFn),
                pfn_write_port: Some(write_port as WritePortFn),
                pfn_read_port: Some(read_port as ReadPortFn),
                pfn_end_doc_port: Some(end_doc_port as EndDocPortFn),
                pfn_close_port: Some(close_port as ClosePortFn),
                pfn_add_port: None,
                pfn_add_port_ex: Some(add_port_ex as AddPortExFn),
                pfn_configure_port: Some(configure_port as ConfigurePortFn),
                pfn_delete_port: Some(delete_port as DeletePortFn),
                pfn_get_printer_data_from_port: None,
                pfn_set_port_time_outs: Some(set_port_time_outs as SetPortTimeOutsFn),
                pfn_xcv_open_port: Some(xcv_open_port as XcvOpenPortFn),
                pfn_xcv_data_port: Some(xcv_data_port as XcvDataPortFn),
                pfn_xcv_close_port: Some(xcv_close_port as XcvClosePortFn),
                pfn_shutdown: Some(shutdown as ShutdownFn),
                pfn_send_recv_bidi_data_from_port: None,
                pfn_notify_used_ports: None,
                pfn_notify_unused_ports: None,
                pfn_power_event: None,
            },
        })
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

unsafe fn from_wide(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

fn is_our_port(name: &str) -> bool {
    name.to_ascii_lowercase()
        .starts_with(&PORT_PREFIX.to_ascii_lowercase())
}

/// Every port this monitor knows about: connected devices plus ports stored
/// in the registry (for example a printer that is currently unplugged).
fn all_port_names() -> Vec<String> {
    let mut names = BTreeSet::new();
    if let Ok(printers) = enumerate() {
        for printer in printers {
            names.insert(printer.port_name);
        }
    }
    for port in registry::list_ports() {
        names.insert(port);
    }
    names.into_iter().collect()
}

unsafe extern "system" fn enum_ports(
    _hmonitor: HANDLE,
    _name: *const u16,
    level: u32,
    ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pcb_returned: *mut u32,
) -> BOOL {
    if pcb_needed.is_null() || pcb_returned.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    *pcb_needed = 0;
    *pcb_returned = 0;
    if level != 1 && level != 2 {
        SetLastError(ERROR_INVALID_LEVEL);
        return FALSE;
    }

    let names = all_port_names();
    let entry_size = if level == 1 {
        std::mem::size_of::<PortInfo1W>()
    } else {
        std::mem::size_of::<PortInfo2W>()
    };
    let header = names.len() * entry_size;
    let strings_start = align_up(header, std::mem::size_of::<usize>());

    // Pre-encode every string: name (+ monitor name + description for level 2).
    let mut strings: Vec<Vec<u16>> = Vec::new();
    for name in &names {
        strings.push(wide(name));
        if level == 2 {
            strings.push(wide(MONITOR_NAME));
            strings.push(wide(PORT_DESCRIPTION));
        }
    }
    let strings_bytes: usize = strings.iter().map(|s| s.len() * 2).sum();
    let needed = strings_start + strings_bytes;
    *pcb_needed = needed as u32;

    if ports.is_null() || (cb_buf as usize) < needed {
        SetLastError(ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }

    let mut cursor = strings_start;
    let mut string_index = 0;
    for (i, name) in names.iter().enumerate() {
        let write_string = |cursor: &mut usize, string_index: &mut usize| -> *mut u16 {
            let s = &strings[*string_index];
            *string_index += 1;
            let at = ports.add(*cursor) as *mut u16;
            ptr::copy_nonoverlapping(s.as_ptr(), at, s.len());
            *cursor += s.len() * 2;
            at
        };
        let name_ptr = write_string(&mut cursor, &mut string_index);
        let entry = ports.add(i * entry_size);
        if level == 1 {
            ptr::write(entry as *mut PortInfo1W, PortInfo1W { name: name_ptr });
        } else {
            let monitor_ptr = write_string(&mut cursor, &mut string_index);
            let desc_ptr = write_string(&mut cursor, &mut string_index);
            ptr::write(
                entry as *mut PortInfo2W,
                PortInfo2W {
                    name: name_ptr,
                    monitor_name: monitor_ptr,
                    description: desc_ptr,
                    port_type: PORT_TYPE_READ | PORT_TYPE_WRITE,
                    reserved: 0,
                },
            );
        }
        let _ = name;
    }
    *pcb_returned = names.len() as u32;
    TRUE
}

unsafe extern "system" fn open_port(_hmonitor: HANDLE, name: *const u16, out: *mut HANDLE) -> BOOL {
    if name.is_null() || out.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let port_name = from_wide(name);
    if !is_our_port(&port_name) {
        SetLastError(ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let config = registry::load_port(&port_name);
    let mut identity = None;
    let mut device_path = config.device_path.clone();
    // Resolve the port to a device now if it is connected; a missing device
    // is not fatal - the queue may exist while the printer is unplugged.
    if let Ok(printers) = enumerate() {
        if let Some(printer) = printers
            .iter()
            .find(|p| p.port_name.eq_ignore_ascii_case(&port_name))
        {
            identity = Some(printer.id.clone());
            if device_path.is_none() {
                device_path = Some(printer.path.clone());
            }
        }
    }
    if identity.is_none() {
        identity = config.identity.as_deref().map(|s| {
            if let Some(rest) = s.strip_prefix("serial:") {
                DeviceId::Serial(rest.to_string())
            } else if let Some(rest) = s.strip_prefix("instance:") {
                DeviceId::Instance(rest.to_string())
            } else {
                DeviceId::Instance(s.to_string())
            }
        });
    }
    let ctx = Box::new(PortContext {
        port_name,
        identity,
        device_path,
        timeout: Duration::from_millis(config.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS) as u64),
        conn: None,
    });
    *out = Box::into_raw(ctx) as HANDLE;
    TRUE
}

unsafe fn ctx<'a>(handle: HANDLE) -> Option<&'a mut PortContext> {
    (handle as *mut PortContext).as_mut()
}

/// Find the device for a port: pinned path first, then identity, then the
/// port name. Enumeration is repeated so a device that was re-plugged is
/// found again.
fn resolve(ctx: &PortContext) -> Option<rongta_usb::UsbPrinter> {
    let printers = enumerate().ok()?;
    if let Some(path) = &ctx.device_path {
        if let Some(p) = printers.iter().find(|p| p.path.eq_ignore_ascii_case(path)) {
            return Some(p.clone());
        }
    }
    if let Some(id) = &ctx.identity {
        if let Some(p) = printers.iter().find(|p| &p.id == id) {
            return Some(p.clone());
        }
    }
    printers
        .into_iter()
        .find(|p| p.port_name.eq_ignore_ascii_case(&ctx.port_name))
}

unsafe extern "system" fn start_doc_port(
    handle: HANDLE,
    _printer_name: *const u16,
    _job_id: u32,
    _level: u32,
    _doc_info: *const u8,
) -> BOOL {
    let Some(ctx) = ctx(handle) else {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    if ctx.conn.is_some() {
        return TRUE;
    }
    let Some(printer) = resolve(ctx) else {
        SetLastError(ERROR_DEVICE_NOT_CONNECTED);
        return FALSE;
    };
    match Connection::open_printer(&printer) {
        Ok(mut conn) => {
            conn.set_timeout(ctx.timeout);
            ctx.identity = Some(printer.id);
            ctx.device_path = Some(printer.path);
            ctx.conn = Some(conn);
            TRUE
        }
        Err(_) => {
            SetLastError(ERROR_DEVICE_NOT_CONNECTED);
            FALSE
        }
    }
}

unsafe extern "system" fn write_port(
    handle: HANDLE,
    buffer: *const u8,
    cb: u32,
    written: *mut u32,
) -> BOOL {
    if written.is_null() || (buffer.is_null() && cb != 0) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    *written = 0;
    let Some(ctx) = ctx(handle) else {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let Some(conn) = ctx.conn.as_mut() else {
        SetLastError(ERROR_DEVICE_NOT_CONNECTED);
        return FALSE;
    };
    let data = std::slice::from_raw_parts(buffer, cb as usize);
    match conn.write_all(data) {
        Ok(()) => {
            *written = cb;
            TRUE
        }
        Err(e) => {
            SetLastError(e.raw_os_error().unwrap_or(1) as u32);
            FALSE
        }
    }
}

unsafe extern "system" fn read_port(
    handle: HANDLE,
    buffer: *mut u8,
    cb: u32,
    read: *mut u32,
) -> BOOL {
    if read.is_null() || (buffer.is_null() && cb != 0) {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    *read = 0;
    let Some(ctx) = ctx(handle) else {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let timeout = ctx.timeout;
    let Some(conn) = ctx.conn.as_mut() else {
        SetLastError(ERROR_DEVICE_NOT_CONNECTED);
        return FALSE;
    };
    let buf = std::slice::from_raw_parts_mut(buffer, cb as usize);
    match conn.read(buf, timeout) {
        Ok(n) => {
            *read = n as u32;
            TRUE
        }
        Err(e) => {
            SetLastError(e.raw_os_error().unwrap_or(1) as u32);
            FALSE
        }
    }
}

unsafe extern "system" fn end_doc_port(handle: HANDLE) -> BOOL {
    if let Some(ctx) = ctx(handle) {
        ctx.conn = None; // closing the handle flushes and releases the device
        TRUE
    } else {
        SetLastError(ERROR_INVALID_PARAMETER);
        FALSE
    }
}

unsafe extern "system" fn close_port(handle: HANDLE) -> BOOL {
    if handle.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    drop(Box::from_raw(handle as *mut PortContext));
    TRUE
}

unsafe extern "system" fn add_port_ex(
    _hmonitor: HANDLE,
    _name: *const u16,
    level: u32,
    buffer: *const u8,
    _monitor_name: *const u16,
) -> BOOL {
    if buffer.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let port_name = match level {
        1 => from_wide((*(buffer as *const PortInfo1W)).name),
        2 => from_wide((*(buffer as *const PortInfo2W)).name),
        _ => {
            SetLastError(ERROR_INVALID_LEVEL);
            return FALSE;
        }
    };
    if port_name.is_empty() || !is_our_port(&port_name) {
        SetLastError(ERROR_ACCESS_DENIED);
        return FALSE;
    }
    let mut config = registry::load_port(&port_name);
    if let Ok(printers) = enumerate() {
        if let Some(printer) = printers
            .iter()
            .find(|p| p.port_name.eq_ignore_ascii_case(&port_name))
        {
            config.identity = Some(printer.id.to_string());
            config.device_path = Some(printer.path.clone());
        }
    }
    if registry::save_port(&port_name, &config) {
        TRUE
    } else {
        FALSE
    }
}

unsafe extern "system" fn configure_port(
    _hmonitor: HANDLE,
    _name: *const u16,
    _hwnd: *mut std::ffi::c_void,
) -> BOOL {
    // Nothing to configure interactively; settings live in the registry and
    // are managed by `rongta-tool`.
    TRUE
}

unsafe extern "system" fn delete_port(
    _hmonitor: HANDLE,
    _name: *const u16,
    _hwnd: *mut std::ffi::c_void,
    port_name: *const u16,
) -> BOOL {
    if port_name.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let port = from_wide(port_name);
    if !is_our_port(&port) {
        SetLastError(ERROR_ACCESS_DENIED);
        return FALSE;
    }
    registry::delete_port(&port);
    TRUE
}

unsafe extern "system" fn set_port_time_outs(
    handle: HANDLE,
    _timeouts: *const std::ffi::c_void,
    _reserved: u32,
) -> BOOL {
    if ctx(handle).is_some() {
        TRUE
    } else {
        SetLastError(ERROR_INVALID_PARAMETER);
        FALSE
    }
}

unsafe extern "system" fn xcv_open_port(
    _hmonitor: HANDLE,
    object: *const u16,
    _access: u32,
    out: *mut HANDLE,
) -> BOOL {
    if out.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let port_name = from_wide(object);
    let ctx = Box::new(XcvContext { port_name });
    *out = Box::into_raw(ctx) as HANDLE;
    TRUE
}

unsafe extern "system" fn xcv_data_port(
    handle: HANDLE,
    data_name: *const u16,
    input: *const u8,
    input_len: u32,
    output: *mut u8,
    output_len: u32,
    output_needed: *mut u32,
) -> u32 {
    let Some(xcv) = (handle as *mut XcvContext).as_mut() else {
        return ERROR_INVALID_PARAMETER;
    };
    let name = from_wide(data_name);
    let config = registry::load_port(&xcv.port_name);
    match name.as_str() {
        "DevicePath" => {
            if output_needed.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            if !input.is_null() && input_len > 0 {
                let value = String::from_utf16_lossy(std::slice::from_raw_parts(
                    input as *const u16,
                    (input_len / 2) as usize,
                ));
                let mut cfg = config;
                cfg.device_path = Some(value.trim_end_matches('\0').to_string());
                return if registry::save_port(&xcv.port_name, &cfg) {
                    0
                } else {
                    5
                };
            }
            let path = config.device_path.unwrap_or_default();
            let bytes: Vec<u8> = wide(&path).iter().flat_map(|u| u.to_le_bytes()).collect();
            *output_needed = bytes.len() as u32;
            if output.is_null() || output_len < bytes.len() as u32 {
                return 122; // ERROR_INSUFFICIENT_BUFFER
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            0
        }
        "Identity" => {
            if output_needed.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let identity = config.identity.unwrap_or_default();
            let bytes: Vec<u8> = wide(&identity)
                .iter()
                .flat_map(|u| u.to_le_bytes())
                .collect();
            *output_needed = bytes.len() as u32;
            if output.is_null() || output_len < bytes.len() as u32 {
                return 122;
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            0
        }
        _ => {
            // Every setting from the shared table is readable/writable by
            // name, plus "PortSettings" for the whole set as `id=value` text.
            if name != "PortSettings" && rongta_settings::def(&name).is_none() {
                return ERROR_INVALID_PARAMETER;
            }
            if output_needed.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            if !input.is_null() && input_len > 0 {
                let value = String::from_utf16_lossy(std::slice::from_raw_parts(
                    input as *const u16,
                    (input_len / 2) as usize,
                ));
                let value = value.trim_end_matches('\0');
                let stored = if name == "PortSettings" {
                    // Store every id=value line.
                    let mut ok = true;
                    for line in value.lines() {
                        if let Some((id, val)) = line.split_once('=') {
                            if rongta_settings::def(id.trim()).is_some() {
                                ok &= registry::save_setting(&xcv.port_name, id.trim(), val.trim());
                            }
                        }
                    }
                    ok
                } else {
                    registry::save_setting(&xcv.port_name, &name, value)
                };
                return if stored { 0 } else { 5 };
            }
            let text = if name == "PortSettings" {
                registry::list_settings(&xcv.port_name)
                    .into_iter()
                    .map(|(k, v)| format!("{k}={v}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            } else {
                registry::load_setting(&xcv.port_name, &name).unwrap_or_default()
            };
            let bytes: Vec<u8> = wide(&text).iter().flat_map(|u| u.to_le_bytes()).collect();
            *output_needed = bytes.len() as u32;
            if output.is_null() || output_len < bytes.len() as u32 {
                return 122; // ERROR_INSUFFICIENT_BUFFER
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len());
            0
        }
    }
}

unsafe extern "system" fn xcv_close_port(handle: HANDLE) -> BOOL {
    if handle.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    drop(Box::from_raw(handle as *mut XcvContext));
    TRUE
}

unsafe extern "system" fn shutdown(hmonitor: HANDLE) {
    if !hmonitor.is_null() {
        drop(Box::from_raw(hmonitor as *mut Monitor));
    }
}

#[allow(dead_code)]
fn default_config() -> PortConfig {
    PortConfig::default()
}
