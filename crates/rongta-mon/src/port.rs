//! Port monitor callbacks and port contexts.
//!
//! Every callback:
//! * runs inside [`std::panic::catch_unwind`] and reports a panic as
//!   `ERROR_INTERNAL_ERROR` instead of unwinding into `spoolsv.exe`;
//! * looks its handle up in a handle table, so unknown or closed handles are
//!   rejected and an object in use by one thread is never freed by another;
//! * keeps per-port state behind a mutex, so concurrent `WritePort`,
//!   `ReadPort` and `EndDocPort` calls on one port are serialized and a
//!   connection is never closed while another thread uses it.

use std::ffi::c_void;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::{self, null, null_mut};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use std::collections::BTreeSet;

use rongta_monreg::{is_valid_port_name, registry, PortConfig};
use rongta_usb::{enumerate, Connection, DeviceId, DeviceLock, Transport, UsbPrinter};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    SetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_HANDLE, ERROR_INVALID_LEVEL,
    ERROR_NOT_ENOUGH_MEMORY, FALSE, HANDLE, TRUE,
};
use windows_sys::Win32::Graphics::Printing::{
    JOB_CONTROL_SENT_TO_PRINTER, SERVER_ACCESS_ADMINISTER,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use crate::logic::{
    self, codes, fill_port_info, handle_xcv, io_error_code, learn_identities, live_for_port, lock,
    lock_fallback, merge_port_names, port_identities, resolve, EnumResult, HandleTable,
    LockFallback, PortStore, XcvContext, MAX_XCV_INPUT,
};

use crate::monitor::{
    ClosePortFn, EndDocPortFn, EnumPortsFn, Monitor2, OpenPortFn, ReadPortFn, SetPortTimeOutsFn,
    ShutdownFn, StartDocPortFn, WritePortFn, XcvClosePortFn, XcvDataPortFn, XcvOpenPortFn,
};

// The spooler router's own exports. A port monitor runs inside spoolsv.exe
// and must call the router in spoolss.dll (as the WDK's localmon does), not
// the client API in winspool.drv, which would turn every call into an RPC
// back into the same spooler. windows-sys binds these names to winspool.drv,
// and a second static import of the same names would collide with its
// import library, so they are resolved at run time from spoolss.dll (always
// loaded in spoolsv.exe).

/// `OpenPrinterW(LPWSTR, LPHANDLE, LPPRINTER_DEFAULTSW)`
type OpenPrinterWFn = unsafe extern "system" fn(
    name: *const u16,
    handle: *mut HANDLE,
    defaults: *const c_void,
) -> BOOL;
/// `SetJobW(HANDLE, DWORD, DWORD, LPBYTE, DWORD)`
type SetJobWFn = unsafe extern "system" fn(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    job: *const u8,
    command: u32,
) -> BOOL;
/// `ClosePrinter(HANDLE)`
type ClosePrinterFn = unsafe extern "system" fn(printer: HANDLE) -> BOOL;

/// Router entry points used to mark jobs as sent.
struct Router {
    open_printer: OpenPrinterWFn,
    set_job: SetJobWFn,
    close_printer: ClosePrinterFn,
}

/// The router functions of spoolss.dll, or `None` when they are not
/// available (jobs are then printed without being marked as sent).
fn router() -> Option<&'static Router> {
    static ROUTER: OnceLock<Option<Router>> = OnceLock::new();
    ROUTER
        .get_or_init(|| {
            let name: Vec<u16> = "spoolss.dll".encode_utf16().chain(Some(0)).collect();
            // SAFETY: NUL-terminated name; System32 only. The module is never
            // freed, so the function pointers stay valid.
            let module =
                unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
            if module.is_null() {
                return None;
            }
            // SAFETY: valid module handle and NUL-terminated export names.
            let (open, set, close) = unsafe {
                (
                    GetProcAddress(module, c"OpenPrinterW".as_ptr().cast())?,
                    GetProcAddress(module, c"SetJobW".as_ptr().cast())?,
                    GetProcAddress(module, c"ClosePrinter".as_ptr().cast())?,
                )
            };
            type Export = unsafe extern "system" fn() -> isize;
            // SAFETY: the exports have exactly these signatures (winspool.h /
            // winsplp.h), with the system calling convention.
            Some(unsafe {
                Router {
                    open_printer: std::mem::transmute::<Export, OpenPrinterWFn>(open),
                    set_job: std::mem::transmute::<Export, SetJobWFn>(set),
                    close_printer: std::mem::transmute::<Export, ClosePrinterFn>(close),
                }
            })
        })
        .as_ref()
}

// The portable error codes must match the SDK values.
const _: () = {
    use windows_sys::Win32::Foundation as F;
    assert!(codes::ERROR_FILE_NOT_FOUND == F::ERROR_FILE_NOT_FOUND);
    assert!(codes::ERROR_ACCESS_DENIED == F::ERROR_ACCESS_DENIED);
    assert!(codes::ERROR_INVALID_DATA == F::ERROR_INVALID_DATA);
    assert!(codes::ERROR_WRITE_FAULT == F::ERROR_WRITE_FAULT);
    assert!(codes::ERROR_GEN_FAILURE == F::ERROR_GEN_FAILURE);
    assert!(codes::ERROR_NOT_SUPPORTED == F::ERROR_NOT_SUPPORTED);
    assert!(codes::ERROR_INVALID_PARAMETER == F::ERROR_INVALID_PARAMETER);
    assert!(codes::ERROR_SEM_TIMEOUT == F::ERROR_SEM_TIMEOUT);
    assert!(codes::ERROR_INSUFFICIENT_BUFFER == F::ERROR_INSUFFICIENT_BUFFER);
    assert!(codes::ERROR_INVALID_NAME == F::ERROR_INVALID_NAME);
    assert!(codes::ERROR_BUSY == F::ERROR_BUSY);
    assert!(codes::ERROR_ALREADY_EXISTS == F::ERROR_ALREADY_EXISTS);
    assert!(codes::ERROR_DEVICE_NOT_CONNECTED == F::ERROR_DEVICE_NOT_CONNECTED);
    assert!(codes::ERROR_INTERNAL_ERROR == F::ERROR_INTERNAL_ERROR);
    assert!(codes::ERROR_UNKNOWN_PORT == F::ERROR_UNKNOWN_PORT);
    assert!(logic::SERVER_ACCESS_ADMINISTER == SERVER_ACCESS_ADMINISTER);
};

/// How long `StartDocPort` waits for another program (GUI, CLI) to release
/// the device. On timeout the job fails with `ERROR_BUSY` and the spooler
/// retries it.
const LOCK_TIMEOUT: Duration = Duration::from_secs(15);

/// Longest string accepted from the spooler (characters).
const MAX_WIDE_LEN: usize = 32 * 1024;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Spooler printer handle opened in `StartDocPort`, closed on drop.
struct SpoolerPrinter {
    handle: HANDLE,
    router: &'static Router,
}

// SAFETY: a spooler printer handle is not tied to the opening thread.
unsafe impl Send for SpoolerPrinter {}

impl SpoolerPrinter {
    /// `OpenPrinterW(pPrinterName)`; `None` when there is no name or the
    /// open fails (the job is still printed, just not marked as sent).
    fn open(name: *const u16) -> Option<Self> {
        if name.is_null() {
            return None;
        }
        let router = router()?;
        let mut handle: HANDLE = null_mut();
        // SAFETY: NUL-terminated name from the spooler, valid out pointer,
        // no defaults.
        let ok = unsafe { (router.open_printer)(name, &mut handle, null()) };
        (ok != 0 && !handle.is_null()).then_some(SpoolerPrinter { handle, router })
    }

    /// Tell the spooler the job has been handed to the printer.
    fn job_sent(&self, job_id: u32) {
        // SAFETY: open printer handle; level 0 takes no job info.
        unsafe {
            (self.router.set_job)(self.handle, job_id, 0, null(), JOB_CONTROL_SENT_TO_PRINTER)
        };
    }
}

impl Drop for SpoolerPrinter {
    fn drop(&mut self) {
        // SAFETY: opened by `OpenPrinterW`, closed exactly once.
        unsafe { (self.router.close_printer)(self.handle) };
    }
}

/// One document between `StartDocPort` and `EndDocPort`. Fields drop in
/// order: the device is closed before the device lock is released.
struct Job {
    conn: Connection,
    /// `None` when the job prints without the lock (see
    /// [`logic::lock_fallback`]).
    _lock: Option<DeviceLock>,
    printer: Option<SpoolerPrinter>,
    job_id: u32,
}

impl Job {
    /// Close the device, release the lock and notify the spooler.
    fn finish(self) {
        let Job {
            conn,
            _lock,
            printer,
            job_id,
        } = self;
        drop(conn);
        drop(_lock);
        if let Some(printer) = printer {
            printer.job_sent(job_id);
        }
    }
}

/// Mutable per-port state.
struct PortState {
    /// Identities the port is known by (see [`logic::resolve`]).
    identities: Vec<DeviceId>,
    /// Device path recorded at install time or by the last successful open.
    device_path: Option<String>,
    timeout: Duration,
    /// Consecutive `StartDocPort` calls that timed out waiting for the
    /// device lock.
    lock_timeouts: u32,
    job: Option<Job>,
}

/// Object behind a port handle.
struct PortHandle {
    name: String,
    state: Mutex<PortState>,
}

/// Monitor instance returned by `InitializePrintMonitor2`.
struct Monitor {
    m2: Monitor2,
}

static PORTS: HandleTable<PortHandle> = HandleTable::new();
static XCVS: HandleTable<XcvContext> = HandleTable::new();
static MONITORS: Mutex<BTreeSet<usize>> = Mutex::new(BTreeSet::new());

/// Create a monitor instance: returns the `hMonitor` handle and the
/// `MONITOR2` table (owned by the instance until `Shutdown`).
pub fn create_monitor() -> (HANDLE, *mut Monitor2) {
    // Older versions stored secrets (the Wi-Fi key) in plaintext under the
    // port keys, which every user can read. Remove them; best effort.
    let _ = registry::purge_all_secrets();
    let monitor = Box::new(Monitor {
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
            // Obsolete for MONITOR2 and required to be NULL; ports are
            // added, configured and deleted through XcvData.
            pfn_add_port: None,
            pfn_add_port_ex: None,
            pfn_configure_port: None,
            pfn_delete_port: None,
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
    });
    let raw = Box::into_raw(monitor);
    lock(&MONITORS).insert(raw as usize);
    // SAFETY: `raw` is a live allocation; the field pointer stays valid
    // until `shutdown` frees it.
    (raw as HANDLE, unsafe { ptr::addr_of_mut!((*raw).m2) })
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Run a BOOL callback body: `Err(code)` and panics become
/// `SetLastError(code)` + `FALSE`.
fn guard_bool(f: impl FnOnce() -> Result<(), u32>) -> BOOL {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => TRUE,
        Ok(Err(code)) => {
            // SAFETY: plain thread-local error code.
            unsafe { SetLastError(code) };
            FALSE
        }
        Err(_) => {
            // SAFETY: as above.
            unsafe { SetLastError(codes::ERROR_INTERNAL_ERROR) };
            FALSE
        }
    }
}

/// Run a DWORD (error code) callback body; a panic is
/// `ERROR_INTERNAL_ERROR`.
fn guard_code(f: impl FnOnce() -> u32) -> u32 {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or(codes::ERROR_INTERNAL_ERROR)
}

/// Read a NUL-terminated UTF-16 string of at most `max` characters from the
/// spooler (no alignment assumed).
///
/// # Safety
/// `ptr` is non-null and points to a NUL-terminated string.
unsafe fn from_wide(ptr: *const u16, max: usize) -> Result<String, u32> {
    let mut units = Vec::new();
    loop {
        if units.len() >= max {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        // SAFETY: the string is NUL-terminated and we stop at the NUL.
        let unit = unsafe { ptr.add(units.len()).read_unaligned() };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    String::from_utf16(&units).map_err(|_| codes::ERROR_INVALID_NAME)
}

fn port_handle(handle: HANDLE) -> Result<std::sync::Arc<PortHandle>, u32> {
    PORTS.get(handle as usize).ok_or(ERROR_INVALID_HANDLE)
}

/// Every port this monitor knows about: connected devices plus ports stored
/// in the registry (for example a printer that is currently unplugged).
fn all_port_names() -> Vec<String> {
    let live = enumerate()
        .unwrap_or_default()
        .into_iter()
        .map(|p| p.port_name);
    merge_port_names(live, registry::list_ports())
}

/// The registry as Xcv storage.
struct RegistryStore;

impl PortStore for RegistryStore {
    fn load_port(&self, port: &str) -> PortConfig {
        registry::load_port(port)
    }
    fn save_port(&mut self, port: &str, config: &PortConfig) -> io::Result<()> {
        registry::try_save_port(port, config)
    }
    fn has_port(&self, port: &str) -> bool {
        registry::has_port(port)
    }
    fn delete_port(&mut self, port: &str) -> io::Result<()> {
        registry::delete_port(port)
    }
    fn load_setting(&self, port: &str, id: &str) -> Option<String> {
        registry::load_setting(port, id)
    }
    fn list_settings(&self, port: &str) -> Vec<(String, String)> {
        registry::list_settings(port)
    }
    fn save_setting(&mut self, port: &str, id: &str, value: &str) -> io::Result<()> {
        registry::try_save_setting(port, id, value)
    }
    fn live_printers(&self) -> Vec<UsbPrinter> {
        enumerate().unwrap_or_default()
    }
}

// ---------------------------------------------------------------------------
// MONITOR2 callbacks
// ---------------------------------------------------------------------------

unsafe extern "system" fn enum_ports(
    _hmonitor: HANDLE,
    _name: *const u16,
    level: u32,
    ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pcb_returned: *mut u32,
) -> BOOL {
    guard_bool(|| {
        if pcb_needed.is_null() || pcb_returned.is_null() {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        // SAFETY: non-null out pointers supplied by the spooler.
        unsafe {
            pcb_needed.write_unaligned(0);
            pcb_returned.write_unaligned(0);
        }
        if level != 1 && level != 2 {
            return Err(ERROR_INVALID_LEVEL);
        }
        let names = all_port_names();
        let buf = if ports.is_null() {
            None
        } else {
            // SAFETY: the spooler's buffer holds `cb_buf` writable bytes.
            Some(unsafe { std::slice::from_raw_parts_mut(ports, cb_buf as usize) })
        };
        match fill_port_info(buf, &names, level) {
            EnumResult::Filled(needed, count) => {
                // SAFETY: as above.
                unsafe {
                    pcb_needed.write_unaligned(needed);
                    pcb_returned.write_unaligned(count);
                }
                Ok(())
            }
            EnumResult::TooSmall(needed) => {
                // SAFETY: as above.
                unsafe { pcb_needed.write_unaligned(needed) };
                Err(ERROR_INSUFFICIENT_BUFFER)
            }
            EnumResult::BadLevel => Err(ERROR_INVALID_LEVEL),
            EnumResult::TooLarge => Err(ERROR_NOT_ENOUGH_MEMORY),
        }
    })
}

unsafe extern "system" fn open_port(_hmonitor: HANDLE, name: *const u16, out: *mut HANDLE) -> BOOL {
    guard_bool(|| {
        if name.is_null() || out.is_null() {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        // SAFETY: non-null, NUL-terminated port name from the spooler.
        let port_name = unsafe { from_wide(name, MAX_WIDE_LEN) }?;
        if !is_valid_port_name(&port_name) {
            return Err(codes::ERROR_UNKNOWN_PORT);
        }
        let config = registry::load_port(&port_name);
        // A missing device is not fatal: the queue may exist while the
        // printer is unplugged.
        let printers = enumerate().unwrap_or_default();
        let live = live_for_port(&printers, &port_name);
        let identities = port_identities(&port_name, &config, live);
        let handle = PORTS.insert(PortHandle {
            state: Mutex::new(PortState {
                identities,
                device_path: config.device_path.clone(),
                timeout: Duration::from_millis(u64::from(config.effective_timeout_ms())),
                lock_timeouts: 0,
                job: None,
            }),
            name: port_name,
        });
        // SAFETY: non-null out pointer.
        unsafe { out.write_unaligned(handle as HANDLE) };
        Ok(())
    })
}

unsafe extern "system" fn start_doc_port(
    handle: HANDLE,
    printer_name: *const u16,
    job_id: u32,
    _level: u32,
    _doc_info: *const u8,
) -> BOOL {
    guard_bool(|| {
        let port = port_handle(handle)?;
        // Before any lock is taken: a spooler call never runs while this
        // port or the device is held.
        let spooler_printer = SpoolerPrinter::open(printer_name);
        let mut state = lock(&port.state);
        if state.job.is_some() {
            return Ok(());
        }
        let printers = enumerate().map_err(|e| io_error_code(&e))?;
        let printer = resolve(
            &printers,
            &port.name,
            &state.identities,
            state.device_path.as_deref(),
        )
        .ok_or(codes::ERROR_DEVICE_NOT_CONNECTED)?
        .clone();
        // Exclusive use of the device for the whole document, so the GUI or
        // the CLI cannot interleave their output with the job. The lock is
        // cooperative and open to every user, so it can delay a job but
        // never block printing for good.
        let device_lock = match DeviceLock::for_printer(&printer, LOCK_TIMEOUT) {
            Ok(device_lock) => {
                state.lock_timeouts = 0;
                Some(device_lock)
            }
            Err(e) => match lock_fallback(&e, &mut state.lock_timeouts) {
                LockFallback::Fail(code) => return Err(code),
                LockFallback::PrintUnlocked => None,
            },
        };
        let mut conn = Connection::open_printer(&printer).map_err(|e| io_error_code(&e))?;
        conn.set_timeout(state.timeout);
        learn_identities(&mut state.identities, &printer);
        state.device_path = Some(printer.path.clone());
        state.job = Some(Job {
            conn,
            _lock: device_lock,
            printer: spooler_printer,
            job_id,
        });
        Ok(())
    })
}

unsafe extern "system" fn write_port(
    handle: HANDLE,
    buffer: *const u8,
    cb: u32,
    written: *mut u32,
) -> BOOL {
    guard_bool(|| {
        if written.is_null() {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        // SAFETY: non-null out pointer.
        unsafe { written.write_unaligned(0) };
        if buffer.is_null() && cb != 0 {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        let port = port_handle(handle)?;
        let mut state = lock(&port.state);
        let job = state
            .job
            .as_mut()
            .ok_or(codes::ERROR_DEVICE_NOT_CONNECTED)?;
        let data: &[u8] = if cb == 0 {
            &[]
        } else {
            // SAFETY: non-null buffer of `cb` readable bytes.
            unsafe { std::slice::from_raw_parts(buffer, cb as usize) }
        };
        let (sent, result) = job.conn.write_all_counted(data);
        // SAFETY: non-null out pointer; `sent <= cb`.
        unsafe { written.write_unaligned(u32::try_from(sent).unwrap_or(cb).min(cb)) };
        match result {
            Ok(()) => Ok(()),
            // Report the partial transfer as progress so the spooler resumes
            // after the bytes the printer already has. The error is dropped;
            // the next call fails on its own if the printer is still stuck.
            Err(_) if sent > 0 => Ok(()),
            Err(e) => Err(io_error_code(&e)),
        }
    })
}

unsafe extern "system" fn read_port(
    handle: HANDLE,
    buffer: *mut u8,
    cb: u32,
    read: *mut u32,
) -> BOOL {
    guard_bool(|| {
        if read.is_null() {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        // SAFETY: non-null out pointer.
        unsafe { read.write_unaligned(0) };
        if buffer.is_null() && cb != 0 {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        let port = port_handle(handle)?;
        let mut state = lock(&port.state);
        let timeout = state.timeout;
        let job = state
            .job
            .as_mut()
            .ok_or(codes::ERROR_DEVICE_NOT_CONNECTED)?;
        let buf: &mut [u8] = if cb == 0 {
            &mut []
        } else {
            // SAFETY: non-null buffer of `cb` writable bytes.
            unsafe { std::slice::from_raw_parts_mut(buffer, cb as usize) }
        };
        let n = job.conn.read(buf, timeout).map_err(|e| io_error_code(&e))?;
        // SAFETY: non-null out pointer; `n <= cb`.
        unsafe { read.write_unaligned(u32::try_from(n).unwrap_or(cb).min(cb)) };
        Ok(())
    })
}

unsafe extern "system" fn end_doc_port(handle: HANDLE) -> BOOL {
    guard_bool(|| {
        let port = port_handle(handle)?;
        // Take the job out under the lock, finish it without holding it.
        let job = lock(&port.state).job.take();
        if let Some(job) = job {
            job.finish();
        }
        Ok(())
    })
}

unsafe extern "system" fn close_port(handle: HANDLE) -> BOOL {
    guard_bool(|| {
        // An unfinished job is closed (device, lock, printer handle) when
        // the last user of the port object lets go of it.
        PORTS
            .remove(handle as usize)
            .map(drop)
            .ok_or(ERROR_INVALID_HANDLE)
    })
}

unsafe extern "system" fn set_port_time_outs(
    handle: HANDLE,
    _timeouts: *const std::ffi::c_void,
    _reserved: u32,
) -> BOOL {
    // USB timeouts come from the port's Timeout value; COMMTIMEOUTS do not
    // apply. Only validate the handle.
    guard_bool(|| port_handle(handle).map(drop))
}

unsafe extern "system" fn xcv_open_port(
    _hmonitor: HANDLE,
    object: *const u16,
    granted_access: u32,
    out: *mut HANDLE,
) -> BOOL {
    guard_bool(|| {
        if out.is_null() {
            return Err(codes::ERROR_INVALID_PARAMETER);
        }
        let object = if object.is_null() {
            None
        } else {
            // SAFETY: non-null, NUL-terminated object name from the spooler.
            Some(unsafe { from_wide(object, MAX_WIDE_LEN) }?)
        };
        let ctx = XcvContext::open(object.as_deref(), granted_access)?;
        let handle = XCVS.insert(ctx);
        // SAFETY: non-null out pointer.
        unsafe { out.write_unaligned(handle as HANDLE) };
        Ok(())
    })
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
    guard_code(|| {
        let Some(ctx) = XCVS.get(handle as usize) else {
            return ERROR_INVALID_HANDLE;
        };
        if data_name.is_null() || output_needed.is_null() {
            return codes::ERROR_INVALID_PARAMETER;
        }
        // SAFETY: non-null out pointer.
        unsafe { output_needed.write_unaligned(0) };
        if (input.is_null() && input_len != 0) || input_len as usize > MAX_XCV_INPUT {
            return codes::ERROR_INVALID_PARAMETER;
        }
        // SAFETY: non-null, NUL-terminated command name.
        let name = match unsafe { from_wide(data_name, 256) } {
            Ok(name) => name,
            Err(code) => return code,
        };
        let input: &[u8] = if input_len == 0 {
            &[]
        } else {
            // SAFETY: non-null buffer of `input_len` readable bytes.
            unsafe { std::slice::from_raw_parts(input, input_len as usize) }
        };
        let out = match handle_xcv(&ctx, &name, input, &mut RegistryStore) {
            Ok(out) => out,
            Err(code) => return code,
        };
        let Ok(len) = u32::try_from(out.len()) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        // SAFETY: non-null out pointer.
        unsafe { output_needed.write_unaligned(len) };
        if len == 0 {
            return 0;
        }
        if output.is_null() || output_len < len {
            return ERROR_INSUFFICIENT_BUFFER;
        }
        // SAFETY: the output buffer holds `output_len >= len` bytes.
        unsafe { ptr::copy_nonoverlapping(out.as_ptr(), output, out.len()) };
        0
    })
}

unsafe extern "system" fn xcv_close_port(handle: HANDLE) -> BOOL {
    guard_bool(|| {
        XCVS.remove(handle as usize)
            .map(drop)
            .ok_or(ERROR_INVALID_HANDLE)
    })
}

unsafe extern "system" fn shutdown(hmonitor: HANDLE) {
    let _ = catch_unwind(|| {
        let mut monitors = lock(&MONITORS);
        if !monitors.remove(&(hmonitor as usize)) {
            return;
        }
        // SAFETY: the handle was produced by `create_monitor` and has just
        // been removed from the live set, so it is freed exactly once.
        drop(unsafe { Box::from_raw(hmonitor as *mut Monitor) });
        if monitors.is_empty() {
            drop(monitors);
            // The spooler closes every handle before Shutdown; release
            // anything left over (devices, locks) all the same.
            drop(PORTS.clear());
            drop(XCVS.clear());
        }
    });
}
