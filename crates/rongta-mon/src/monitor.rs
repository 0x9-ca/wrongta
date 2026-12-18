//! ABI definitions for the print monitor interface (`winsplp.h`) and the
//! `InitializePrintMonitor2` export.
//!
//! The structs mirror the Windows SDK layout exactly; the spooler reads
//! `MONITOR2` by field offset, so field order is ABI, not style. Every
//! callback signature matches `winsplp.h` (argument count matters: on x86
//! these are `stdcall` and the callee pops its arguments).

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{
    SetLastError, ERROR_INTERNAL_ERROR, ERROR_INVALID_PARAMETER, HANDLE, HWND,
};

use crate::port;

/// `MONITORINIT` passed to `InitializePrintMonitor2`.
#[repr(C)]
pub struct MonitorInit {
    pub cb_size: u32,
    pub h_spooler: HANDLE,
    /// `HKEYMONITOR`
    pub hck_registry_root: *mut c_void,
    /// `PMONITORREG`
    pub p_monitor_reg: *mut c_void,
    pub b_local: BOOL,
    pub psz_server_name: *const u16,
}

pub type EnumPortsFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, *mut u8, u32, *mut u32, *mut u32) -> BOOL;
pub type OpenPortFn = unsafe extern "system" fn(HANDLE, *const u16, *mut HANDLE) -> BOOL;
pub type OpenPortExFn = unsafe extern "system" fn(
    HANDLE,
    HANDLE,
    *const u16,
    *const u16,
    *mut HANDLE,
    *mut Monitor2,
) -> BOOL;
pub type StartDocPortFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, u32, *const u8) -> BOOL;
pub type WritePortFn = unsafe extern "system" fn(HANDLE, *const u8, u32, *mut u32) -> BOOL;
pub type ReadPortFn = unsafe extern "system" fn(HANDLE, *mut u8, u32, *mut u32) -> BOOL;
pub type EndDocPortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
pub type ClosePortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
/// `(hMonitor, pName, hWnd, pMonitorName)`
pub type AddPortFn = unsafe extern "system" fn(HANDLE, *const u16, HWND, *const u16) -> BOOL;
/// `(hMonitor, pName, Level, lpBuffer, lpMonitorName)`
pub type AddPortExFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, *const u8, *const u16) -> BOOL;
/// `(hMonitor, pName, hWnd, pPortName)`
pub type ConfigurePortFn = unsafe extern "system" fn(HANDLE, *const u16, HWND, *const u16) -> BOOL;
/// `(hMonitor, pName, hWnd, pPortName)`
pub type DeletePortFn = unsafe extern "system" fn(HANDLE, *const u16, HWND, *const u16) -> BOOL;
pub type GetPrinterDataFromPortFn = unsafe extern "system" fn(
    HANDLE,
    u32,
    *const u16,
    *const u16,
    u32,
    *mut u16,
    u32,
    *mut u32,
) -> BOOL;
pub type SetPortTimeOutsFn = unsafe extern "system" fn(HANDLE, *const c_void, u32) -> BOOL;
pub type XcvOpenPortFn = unsafe extern "system" fn(HANDLE, *const u16, u32, *mut HANDLE) -> BOOL;
pub type XcvDataPortFn =
    unsafe extern "system" fn(HANDLE, *const u16, *const u8, u32, *mut u8, u32, *mut u32) -> u32;
pub type XcvClosePortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
pub type ShutdownFn = unsafe extern "system" fn(HANDLE);
pub type SendRecvBidiDataFromPortFn =
    unsafe extern "system" fn(HANDLE, u32, *const u16, *const c_void, *mut *mut c_void) -> u32;
/// `DWORD (hMonitor, cPorts, PCWSTR *ppszPorts)`
pub type NotifyPortsFn = unsafe extern "system" fn(HANDLE, u32, *const *const u16) -> u32;
/// `DWORD (hMonitor, event, POWERBROADCAST_SETTING *)`
pub type PowerEventFn = unsafe extern "system" fn(HANDLE, u32, *const c_void) -> u32;

/// `MONITOR2`, in the exact order declared by `winsplp.h`.
///
/// `pfnAddPort`, `pfnAddPortEx`, `pfnConfigurePort` and `pfnDeletePort` are
/// obsolete for `MONITOR2` and must be NULL; port administration goes
/// through XcvData (`AddPort`, `DeletePort`, ...).
#[repr(C)]
pub struct Monitor2 {
    pub cb_size: u32,
    pub pfn_enum_ports: Option<EnumPortsFn>,
    pub pfn_open_port: Option<OpenPortFn>,
    pub pfn_open_port_ex: Option<OpenPortExFn>,
    pub pfn_start_doc_port: Option<StartDocPortFn>,
    pub pfn_write_port: Option<WritePortFn>,
    pub pfn_read_port: Option<ReadPortFn>,
    pub pfn_end_doc_port: Option<EndDocPortFn>,
    pub pfn_close_port: Option<ClosePortFn>,
    pub pfn_add_port: Option<AddPortFn>,
    pub pfn_add_port_ex: Option<AddPortExFn>,
    pub pfn_configure_port: Option<ConfigurePortFn>,
    pub pfn_delete_port: Option<DeletePortFn>,
    pub pfn_get_printer_data_from_port: Option<GetPrinterDataFromPortFn>,
    pub pfn_set_port_time_outs: Option<SetPortTimeOutsFn>,
    pub pfn_xcv_open_port: Option<XcvOpenPortFn>,
    pub pfn_xcv_data_port: Option<XcvDataPortFn>,
    pub pfn_xcv_close_port: Option<XcvClosePortFn>,
    pub pfn_shutdown: Option<ShutdownFn>,
    pub pfn_send_recv_bidi_data_from_port: Option<SendRecvBidiDataFromPortFn>,
    pub pfn_notify_used_ports: Option<NotifyPortsFn>,
    pub pfn_notify_unused_ports: Option<NotifyPortsFn>,
    pub pfn_power_event: Option<PowerEventFn>,
}

// Layout checks: a DWORD (padded to pointer alignment) followed by 22
// function pointers; MONITORINIT has six pointer-sized slots.
const _: () = assert!(size_of::<Monitor2>() == 23 * size_of::<usize>());
const _: () = assert!(size_of::<MonitorInit>() == 6 * size_of::<usize>());

/// `InitializePrintMonitor2` - entry point looked up by the spooler.
///
/// # Safety
/// Called by the spooler with a valid `MONITORINIT` and out pointer.
#[allow(non_snake_case)]
#[export_name = "InitializePrintMonitor2"]
pub unsafe extern "system" fn InitializePrintMonitor2(
    init: *const MonitorInit,
    out_handle: *mut HANDLE,
) -> *mut Monitor2 {
    let result = std::panic::catch_unwind(|| {
        if init.is_null() || out_handle.is_null() {
            SetLastError(ERROR_INVALID_PARAMETER);
            return ptr::null_mut();
        }
        // SAFETY: non-null; the spooler passes a MONITORINIT. Only cbSize is
        // read before it is known to cover the rest.
        let cb_size = unsafe { ptr::addr_of!((*init).cb_size).read_unaligned() };
        if (cb_size as usize) < size_of::<MonitorInit>() {
            SetLastError(ERROR_INVALID_PARAMETER);
            return ptr::null_mut();
        }
        // SAFETY: cbSize covers the whole struct.
        let b_local = unsafe { ptr::addr_of!((*init).b_local).read_unaligned() };
        // The original monitor was local-only as well ("bLocal=%d" check).
        if b_local == 0 {
            SetLastError(ERROR_INVALID_PARAMETER);
            return ptr::null_mut();
        }
        let (handle, m2) = port::create_monitor();
        // SAFETY: non-null out pointer supplied by the spooler.
        unsafe { *out_handle = handle };
        m2
    });
    result.unwrap_or_else(|_| {
        SetLastError(ERROR_INTERNAL_ERROR);
        ptr::null_mut()
    })
}
