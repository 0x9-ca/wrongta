//! ABI definitions for the print monitor interface (`winsplp.h`).
//!
//! The structs mirror the Windows SDK layout exactly; the spooler reads
//! `MONITOR2` by field offset, so field order is ABI, not style.

use std::ffi::c_void;
use std::ptr;

use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{SetLastError, HANDLE, ERROR_INVALID_PARAMETER};
use windows_sys::Win32::System::Registry::HKEY;

use crate::port;

/// `MONITORINIT` passed to `InitializePrintMonitor2`.
#[repr(C)]
pub struct MonitorInit {
    pub cb_size: u32,
    pub h_spooler: HANDLE,
    pub hck_registry_root: HKEY,
    pub p_monitor_reg: *mut c_void,
    pub b_local: BOOL,
    pub psz_server_name: *const u16,
    pub psz_monitor_name: *const u16,
}

pub type EnumPortsFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, *mut u8, u32, *mut u32, *mut u32) -> BOOL;
pub type OpenPortFn = unsafe extern "system" fn(HANDLE, *const u16, *mut HANDLE) -> BOOL;
pub type OpenPortExFn =
    unsafe extern "system" fn(HANDLE, HANDLE, *const u16, *const u16, *mut HANDLE, *mut Monitor2) -> BOOL;
pub type StartDocPortFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, u32, *const u8) -> BOOL;
pub type WritePortFn = unsafe extern "system" fn(HANDLE, *const u8, u32, *mut u32) -> BOOL;
pub type ReadPortFn = unsafe extern "system" fn(HANDLE, *mut u8, u32, *mut u32) -> BOOL;
pub type EndDocPortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
pub type ClosePortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
pub type AddPortFn = unsafe extern "system" fn(HANDLE, *const u16, *mut c_void, *const u16) -> BOOL;
pub type AddPortExFn =
    unsafe extern "system" fn(HANDLE, *const u16, u32, *const u8, *const u16) -> BOOL;
pub type ConfigurePortFn = unsafe extern "system" fn(HANDLE, *const u16, *mut c_void) -> BOOL;
pub type DeletePortFn =
    unsafe extern "system" fn(HANDLE, *const u16, *mut c_void, *const u16) -> BOOL;
pub type GetPrinterDataFromPortFn =
    unsafe extern "system" fn(HANDLE, u32, *const u16, *const u16, u32, *mut u16, u32, *mut u32) -> u32;
pub type SetPortTimeOutsFn = unsafe extern "system" fn(HANDLE, *const c_void, u32) -> BOOL;
pub type XcvOpenPortFn = unsafe extern "system" fn(HANDLE, *const u16, u32, *mut HANDLE) -> BOOL;
pub type XcvDataPortFn =
    unsafe extern "system" fn(HANDLE, *const u16, *const u8, u32, *mut u8, u32, *mut u32) -> u32;
pub type XcvClosePortFn = unsafe extern "system" fn(HANDLE) -> BOOL;
pub type ShutdownFn = unsafe extern "system" fn(HANDLE);
pub type SendRecvBidiDataFromPortFn =
    unsafe extern "system" fn(HANDLE, u32, *const u16, *mut c_void, *mut *mut c_void) -> u32;
pub type NotifyUsageFn = unsafe extern "system" fn(HANDLE, *const u16, u32) -> BOOL;
pub type PowerNotifyFn = unsafe extern "system" fn(HANDLE, u32, *const c_void) -> BOOL;

/// `MONITOR2`, in the exact order declared by `winsplp.h`.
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
    pub pfn_notify_used_ports: Option<NotifyUsageFn>,
    pub pfn_notify_unused_ports: Option<NotifyUsageFn>,
    pub pfn_power_event: Option<PowerNotifyFn>,
}

/// `InitializePrintMonitor2` - entry point looked up by the spooler.
///
/// # Safety
/// Called by the spooler with valid pointers.
#[allow(non_snake_case)]
#[export_name = "InitializePrintMonitor2"]
pub unsafe extern "system" fn InitializePrintMonitor2(
    init: *const MonitorInit,
    out_handle: *mut HANDLE,
) -> *mut Monitor2 {
    if init.is_null() || out_handle.is_null() {
        SetLastError(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let init = &*init;
    // The original monitor was local-only as well ("bLocal=%d" check).
    if init.b_local == 0 {
        SetLastError(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    match port::Monitor::create() {
        Some(monitor) => {
            let raw = Box::into_raw(Box::new(monitor));
            *out_handle = raw as HANDLE;
            &mut (*raw).m2
        }
        None => ptr::null_mut(),
    }
}
