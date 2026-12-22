//! COM server and CPSUI property page for the Rongta OEM UI plug-in.
//!
//! # Panic containment
//!
//! Every function exported from the DLL or handed to Windows as a callback
//! (COM methods, `DllGetClassObject`, the CPSUI callback and the dialog
//! procedure) runs its body inside [`ffi_guard`], which catches a Rust
//! panic and turns it into the documented failure value (`E_FAIL`, `0`,
//! `FALSE`). A panic therefore never unwinds into the host process (an
//! Explorer, print UI or elevated MMC process).
//!
//! # Page data ownership
//!
//! The state of a property page lives in a process-wide [`PageTable`]
//! keyed by a small integer id; Windows only ever sees the id (as
//! `lParamInit`, `PROPSHEETPAGEW.lParam` and a window property), never a
//! pointer. The table entry is the single owner: it is created in
//! `DevicePropertySheets(INIT)` and removed by the page callback's
//! `PROPSHEETUI_REASON_DESTROY`, or by `DevicePropertySheets` itself when
//! CPSUI refuses the page. Removal is idempotent, so CPSUI's documented
//! "DESTROY after a failed INIT" cannot cause a double free, and code that
//! is still running holds an `Arc`.

#![allow(non_snake_case)]

use std::ffi::c_void;
use std::io;
use std::ptr::{addr_of, null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows_sys::core::{GUID, PWSTR};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_INSUFFICIENT_BUFFER, HANDLE, HINSTANCE, HMODULE,
    HWND, INVALID_HANDLE_VALUE, LPARAM, WPARAM,
};
use windows_sys::Win32::Graphics::Printing::{
    ClosePrinter, GetPrinterW, OpenPrinterW, PRINTER_HANDLE, PRINTER_INFO_2W,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_EXECUTE, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, READ_CONTROL,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::LibraryLoader::{
    GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows_sys::Win32::System::Threading::{CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW};
use windows_sys::Win32::UI::Controls::{PROPSHEETPAGEW, PSP_DLGINDIRECT, PSP_USETITLE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetDlgItem, GetDlgItemTextW, GetPropW, MessageBoxW, RemovePropW, SendDlgItemMessageW,
    SetDlgItemTextW, SetPropW, BN_CLICKED, LBN_SELCHANGE, LB_ADDSTRING, LB_GETCOUNT, LB_GETCURSEL,
    LB_RESETCONTENT, LB_SETCURSEL, MB_ICONWARNING, MB_OK, WM_COMMAND, WM_DESTROY, WM_INITDIALOG,
};

use rongta_settings::{def, parse_value};

use crate::model;
use crate::policy::{self, PortTarget};
use crate::state::{counter_dec, counter_inc, ffi_guard, id_from_lparam, lock, PageTable};
use crate::template::{
    build_dialog_words, ID_HELP, ID_INFO, ID_LIST, ID_OPEN, ID_RELOAD, ID_SET, ID_VALUE,
};

type Hresult = i32;
const S_OK: Hresult = 0;
const S_FALSE: Hresult = 1;
const E_NOTIMPL: Hresult = 0x8000_4001u32 as Hresult;
const E_NOINTERFACE: Hresult = 0x8000_4002u32 as Hresult;
const E_POINTER: Hresult = 0x8000_4003u32 as Hresult;
const E_FAIL: Hresult = 0x8000_4005u32 as Hresult;
const CLASS_E_NOAGGREGATION: Hresult = 0x8004_0110u32 as Hresult;
const CLASS_E_CLASSNOTAVAILABLE: Hresult = 0x8004_0111u32 as Hresult;

const IID_IUNKNOWN: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_ICLASSFACTORY: GUID = GUID {
    data1: 1,
    data2: 0,
    data3: 0,
    data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46],
};
const IID_IPRINTOEMUI: GUID = GUID {
    data1: 0xC6A7_A9D0,
    data2: 0x774C,
    data3: 0x11D1,
    data4: [0x94, 0x7F, 0x00, 0xA0, 0xC9, 0x06, 0x40, 0xB8],
};
const CLSID_OEMUI: GUID = GUID {
    data1: 0xABCE_80D7,
    data2: 0x9F46,
    data3: 0x11D1,
    data4: [0x88, 0x2A, 0x00, 0xC0, 0x4F, 0xB9, 0x61, 0xEC],
};

const OEMGI_GETSIGNATURE: u32 = 1;
const OEMGI_GETINTERFACEVERSION: u32 = 2;
const OEMGI_GETVERSION: u32 = 3;
const OEMGI_GETREQUESTEDHELPERINTERFACES: u32 = 5;
const SIGNATURE: u32 = u32::from_le_bytes(*b"RtUI");
const INTERFACE_VERSION: u32 = 0x0001_0000;
const PLUGIN_VERSION: u32 = 1;

const PROPSHEETUI_REASON_INIT: u16 = 0;
const PROPSHEETUI_REASON_GET_INFO_HEADER: u16 = 1;
const PROPSHEETUI_REASON_DESTROY: u16 = 2;
const PROPSHEETUI_REASON_SET_RESULT: u16 = 3;
const CPSFUNC_ADD_PROPSHEETPAGEW: u32 = 1;
const CPSFUNC_ADD_PFNPROPSHEETUIW: u32 = 5;

/// Longest NUL-terminated string read from a pointer Windows hands us.
const MAX_WIDE_STRING: usize = 32_768;

/// Window property holding the page id of a property page dialog.
const PAGE_PROP: windows_sys::core::PCWSTR = windows_sys::core::w!("RongtaUiPageId");

type PfnComPropSheet = unsafe extern "system" fn(HANDLE, u32, isize, isize) -> isize;

/// `PROPSHEETUI_INFO` from compstui.h.
#[repr(C)]
pub struct PropsheetUiInfo {
    pub cb_size: u16,
    pub version: u16,
    pub flags: u16,
    pub reason: u16,
    pub h_com_prop_sheet: HANDLE,
    pub pfn_com_prop_sheet: Option<PfnComPropSheet>,
    pub l_param_init: isize,
    pub user_data: usize,
    pub result: usize,
}

/// `SETRESULT_INFO` from compstui.h.
#[repr(C)]
struct SetResultInfo {
    cb_size: u16,
    w_reserved: u16,
    h_set_result: HANDLE,
    result: isize,
}

/// `OEMUIPSPARAM` from printoem.h.
#[repr(C)]
struct OemUiPsparam {
    cb_size: u32,
    poemuiobj: *mut c_void,
    h_printer: HANDLE,
    p_printer_name: *mut u16,
    h_module: HANDLE,
    h_oem_heap: HANDLE,
    p_public_dm: *mut c_void,
    p_oem_dm: *mut c_void,
    p_oem_user_data: *mut c_void,
    dw_flags: u32,
    p_om_entry: *mut c_void,
}

fn guid_eq(a: *const GUID, b: &GUID) -> bool {
    if a.is_null() {
        return false;
    }
    // SAFETY: non-null GUID pointers passed by COM callers point to a GUID;
    // read_unaligned tolerates any alignment.
    let a = unsafe { a.read_unaligned() };
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// Read a NUL-terminated UTF-16 string, at most [`MAX_WIDE_STRING`] units.
///
/// # Safety
/// `ptr` must be null or point to a readable NUL-terminated UTF-16 string.
unsafe fn ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: the caller guarantees a NUL-terminated string; we stop at
    // the terminator or at the bound.
    while len < MAX_WIDE_STRING && unsafe { ptr.add(len).read_unaligned() } != 0 {
        len += 1;
    }
    let units: Vec<u16> = (0..len)
        // SAFETY: every index below `len` was read above.
        .map(|i| unsafe { ptr.add(i).read_unaligned() })
        .collect();
    String::from_utf16_lossy(&units)
}

// ---------------------------------------------------------------------------
// COM plumbing
// ---------------------------------------------------------------------------

type QueryInterfaceFn =
    unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> Hresult;
type AddRefFn = unsafe extern "system" fn(*mut c_void) -> u32;
type ReleaseFn = unsafe extern "system" fn(*mut c_void) -> u32;
type CreateInstanceFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, *const GUID, *mut *mut c_void) -> Hresult;
type LockServerFn = unsafe extern "system" fn(*mut c_void, i32) -> Hresult;

#[repr(C)]
struct IClassFactoryVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    create_instance: CreateInstanceFn,
    lock_server: LockServerFn,
}

#[repr(C)]
struct ClassFactory {
    vtbl: &'static IClassFactoryVtbl,
}

static CLASS_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: cf_query_interface,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

/// The class factory is a static singleton; its reference count only
/// affects [`DllCanUnloadNow`].
static CLASS_FACTORY: ClassFactory = ClassFactory {
    vtbl: &CLASS_FACTORY_VTBL,
};

/// References held on the static class factory.
static FACTORY_REFS: AtomicU32 = AtomicU32::new(0);
/// Outstanding `IClassFactory::LockServer(TRUE)` calls.
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);
/// Live `OemUi` objects.
static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn cf_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: ppv is a non-null out pointer supplied by the COM caller.
        unsafe { ppv.write_unaligned(null_mut()) };
        if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_ICLASSFACTORY) {
            counter_inc(&FACTORY_REFS);
            // SAFETY: as above.
            unsafe { ppv.write_unaligned(this) };
            S_OK
        } else {
            E_NOINTERFACE
        }
    })
}

unsafe extern "system" fn cf_add_ref(_this: *mut c_void) -> u32 {
    ffi_guard(0, || counter_inc(&FACTORY_REFS))
}

unsafe extern "system" fn cf_release(_this: *mut c_void) -> u32 {
    ffi_guard(0, || counter_dec(&FACTORY_REFS).unwrap_or(0))
}

unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: non-null out pointer from the COM caller.
        unsafe { ppv.write_unaligned(null_mut()) };
        if !outer.is_null() {
            return CLASS_E_NOAGGREGATION;
        }
        let object = Box::into_raw(Box::new(OemUi {
            vtbl: &OEM_UI_VTBL,
            refs: AtomicU32::new(1),
        }));
        counter_inc(&LIVE_OBJECTS);
        // SAFETY: `object` is a live OemUi with one reference, which the
        // release below drops again (freeing it if QueryInterface failed).
        unsafe {
            let hr = ui_query_interface(object.cast(), riid, ppv);
            ui_release(object.cast());
            hr
        }
    })
}

unsafe extern "system" fn cf_lock_server(_this: *mut c_void, lock: i32) -> Hresult {
    ffi_guard(E_FAIL, || {
        if lock != 0 {
            counter_inc(&SERVER_LOCKS);
        } else {
            counter_dec(&SERVER_LOCKS);
        }
        S_OK
    })
}

/// Entry point called by UniDrv to obtain the class factory.
///
/// # Safety
/// `clsid`, `iid` and `ppv` must follow the COM `DllGetClassObject` contract:
/// `ppv` must point to writable storage and the GUID pointers must be valid
/// for the duration of the call.
#[no_mangle]
pub unsafe extern "system" fn DllGetClassObject(
    clsid: *const GUID,
    iid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: non-null out pointer from the COM loader.
        unsafe { ppv.write_unaligned(null_mut()) };
        if !guid_eq(clsid, &CLSID_OEMUI) {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        // SAFETY: the class factory is a static with a valid vtable.
        unsafe { cf_query_interface(addr_of!(CLASS_FACTORY) as *mut c_void, iid, ppv) }
    })
}

/// Entry point used by the driver to decide whether the DLL may be unloaded.
///
/// The DLL stays loaded while COM objects, class factory references, server
/// locks or property pages (whose callbacks point into this DLL) exist.
///
/// # Safety
/// Called by the COM loader; it only touches process-global state.
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> Hresult {
    ffi_guard(S_FALSE, || {
        let busy = LIVE_OBJECTS.load(Ordering::SeqCst) != 0
            || FACTORY_REFS.load(Ordering::SeqCst) != 0
            || SERVER_LOCKS.load(Ordering::SeqCst) != 0
            || !PAGES.is_empty();
        if busy {
            S_FALSE
        } else {
            S_OK
        }
    })
}

// ---------------------------------------------------------------------------
// IPrintOemUI
// ---------------------------------------------------------------------------

#[repr(C)]
struct OemUi {
    vtbl: &'static IPrintOemUiVtbl,
    refs: AtomicU32,
}

type GetInfoFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> Hresult;
type DevModeFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> Hresult;
type PublishFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> Hresult;
type CommonUiFn = unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> Hresult;
type SheetsFn = unsafe extern "system" fn(*mut c_void, *mut PropsheetUiInfo, isize) -> Hresult;
type DevQueryFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    *mut c_void,
) -> Hresult;
type DevCapsFn = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    HANDLE,
    *mut u16,
    u16,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    u32,
    *mut u32,
) -> Hresult;
type UpgradeFn = unsafe extern "system" fn(*mut c_void, u32, *mut u8) -> Hresult;
type PrinterEventFn = unsafe extern "system" fn(*mut c_void, *mut u16, i32, u32, isize) -> Hresult;
type DriverEventFn = unsafe extern "system" fn(*mut c_void, u32, u32, *mut u8, isize) -> Hresult;
type ColorProfileFn = unsafe extern "system" fn(
    *mut c_void,
    HANDLE,
    *mut c_void,
    *mut c_void,
    *mut c_void,
    u32,
    *mut c_void,
    *mut u32,
    *mut u32,
) -> Hresult;
type FontDlgFn = unsafe extern "system" fn(*mut c_void, HWND, u32, usize, isize) -> Hresult;
type FontsFn = unsafe extern "system" fn(*mut c_void, HANDLE, HANDLE, *mut u16) -> Hresult;

#[repr(C)]
struct IPrintOemUiVtbl {
    query_interface: QueryInterfaceFn,
    add_ref: AddRefFn,
    release: ReleaseFn,
    get_info: GetInfoFn,
    dev_mode: DevModeFn,
    publish_driver_interface: PublishFn,
    common_ui_prop: CommonUiFn,
    document_property_sheets: SheetsFn,
    device_property_sheets: SheetsFn,
    dev_query_print_ex: DevQueryFn,
    device_capabilities: DevCapsFn,
    upgrade_printer: UpgradeFn,
    printer_event: PrinterEventFn,
    driver_event: DriverEventFn,
    query_color_profile: ColorProfileFn,
    font_installer_dlg_proc: FontDlgFn,
    update_external_fonts: FontsFn,
}

static OEM_UI_VTBL: IPrintOemUiVtbl = IPrintOemUiVtbl {
    query_interface: ui_query_interface,
    add_ref: ui_add_ref,
    release: ui_release,
    get_info: ui_get_info,
    dev_mode: ui_dev_mode,
    publish_driver_interface: ui_publish_driver_interface,
    common_ui_prop: ui_common_ui_prop,
    document_property_sheets: ui_document_property_sheets,
    device_property_sheets: ui_device_property_sheets,
    dev_query_print_ex: ui_dev_query_print_ex,
    device_capabilities: ui_device_capabilities,
    upgrade_printer: ui_upgrade_printer,
    printer_event: ui_printer_event,
    driver_event: ui_driver_event,
    query_color_profile: ui_query_color_profile,
    font_installer_dlg_proc: ui_font_installer_dlg_proc,
    update_external_fonts: ui_update_external_fonts,
};

unsafe extern "system" fn ui_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if ppv.is_null() {
            return E_POINTER;
        }
        // SAFETY: non-null out pointer from the COM caller.
        unsafe { ppv.write_unaligned(null_mut()) };
        if this.is_null() {
            return E_POINTER;
        }
        if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_IPRINTOEMUI) {
            // SAFETY: `this` is an OemUi created by cf_create_instance.
            unsafe {
                ui_add_ref(this);
                ppv.write_unaligned(this);
            }
            S_OK
        } else {
            E_NOINTERFACE
        }
    })
}

unsafe extern "system" fn ui_add_ref(this: *mut c_void) -> u32 {
    ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        // SAFETY: COM guarantees `this` is a live OemUi.
        let object = unsafe { &*(this as *const OemUi) };
        counter_inc(&object.refs)
    })
}

unsafe extern "system" fn ui_release(this: *mut c_void) -> u32 {
    ffi_guard(0, || {
        if this.is_null() {
            return 0;
        }
        // SAFETY: COM guarantees `this` is a live OemUi.
        let object = unsafe { &*(this as *const OemUi) };
        match counter_dec(&object.refs) {
            Some(0) => {
                // SAFETY: the last reference is gone; the object was created
                // by Box::into_raw in cf_create_instance.
                drop(unsafe { Box::from_raw(this as *mut OemUi) });
                counter_dec(&LIVE_OBJECTS);
                0
            }
            Some(left) => left,
            // Over-release by the caller: never free twice.
            None => 0,
        }
    })
}

unsafe extern "system" fn ui_get_info(
    _this: *mut c_void,
    mode: u32,
    buffer: *mut c_void,
    size: u32,
    needed: *mut u32,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if needed.is_null() {
            return E_POINTER;
        }
        let value = match mode {
            OEMGI_GETSIGNATURE => SIGNATURE,
            OEMGI_GETINTERFACEVERSION => INTERFACE_VERSION,
            OEMGI_GETVERSION => PLUGIN_VERSION,
            OEMGI_GETREQUESTEDHELPERINTERFACES => 0,
            _ => return E_NOTIMPL,
        };
        // SAFETY: non-null out pointer supplied by UniDrv.
        unsafe { needed.write_unaligned(4) };
        if buffer.is_null() {
            return S_OK;
        }
        if size < 4 {
            return E_FAIL;
        }
        // SAFETY: UniDrv supplied a buffer of at least `size` (>= 4) bytes.
        unsafe { (buffer as *mut u32).write_unaligned(value) };
        S_OK
    })
}

unsafe extern "system" fn ui_dev_mode(
    _this: *mut c_void,
    _mode: u32,
    _param: *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_publish_driver_interface(
    _this: *mut c_void,
    _driver: *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || S_OK)
}

unsafe extern "system" fn ui_common_ui_prop(
    _this: *mut c_void,
    _mode: u32,
    _param: *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_document_property_sheets(
    _this: *mut c_void,
    _info: *mut PropsheetUiInfo,
    _lparam: isize,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

/// `IPrintOemUI::DevicePropertySheets`.
///
/// Follows the OEM UI contract: `PSUIInfo->Result` carries the CPSUI result
/// of the reason, and the HRESULT is `S_OK` on success and `E_FAIL` when the
/// page could not be added.
unsafe extern "system" fn ui_device_property_sheets(
    _this: *mut c_void,
    info: *mut PropsheetUiInfo,
    lparam: isize,
) -> Hresult {
    ffi_guard(E_FAIL, || {
        if info.is_null() {
            return E_POINTER;
        }
        // SAFETY: UniDrv passes a valid PROPSHEETUI_INFO for this call.
        let info = unsafe { &mut *info };
        let (result, hr) = match info.reason {
            PROPSHEETUI_REASON_INIT => {
                // SAFETY: lParamInit is the OEMUIPSPARAM UniDrv documents
                // for DevicePropertySheets(INIT).
                let added = unsafe { add_device_page(info) };
                if added > 0 {
                    (added as usize, S_OK)
                } else {
                    (0, E_FAIL)
                }
            }
            PROPSHEETUI_REASON_GET_INFO_HEADER | PROPSHEETUI_REASON_DESTROY => (1, S_OK),
            PROPSHEETUI_REASON_SET_RESULT => {
                // SAFETY: for SET_RESULT, lParam is a SETRESULT_INFO.
                (unsafe { set_result_value(lparam) }, S_OK)
            }
            // GET_ICON and future reasons: nothing to contribute.
            _ => (0, S_OK),
        };
        info.result = result;
        hr
    })
}

/// The `Result` of a `SETRESULT_INFO` passed as `lparam`.
///
/// # Safety
/// `lparam` must be null or point to a `SETRESULT_INFO`.
unsafe fn set_result_value(lparam: isize) -> usize {
    let set = lparam as *const SetResultInfo;
    if set.is_null() {
        return 0;
    }
    // SAFETY: guaranteed by the caller.
    unsafe { addr_of!((*set).result).read_unaligned() as usize }
}

/// Register the page state and hand the page callback to CPSUI. Returns
/// CPSUI's result (> 0 on success).
///
/// # Safety
/// `info.l_param_init` must be null or the `OEMUIPSPARAM` of this call.
unsafe fn add_device_page(info: &PropsheetUiInfo) -> isize {
    let Some(add) = info.pfn_com_prop_sheet else {
        return 0;
    };
    let param = info.l_param_init as *const OemUiPsparam;
    // SAFETY: guaranteed by the caller.
    let (printer, port_list) = unsafe { printer_and_ports(param) };
    let target = policy::classify_port_with(&printer, &port_list, printer_for_usb_port);
    let editable = target.editable_port().is_some();
    let mut info_text = target.describe(&printer);
    if editable {
        info_text.push_str(
            " To change the settings of the Windows queue, use the Windows queue settings tab in the Wrongta Printer Tool.",
        );
    }
    let id = PAGES.register(PageState {
        target,
        editable,
        info_text,
        ids: Mutex::new(Vec::new()),
    });
    let Some(id) = id else {
        return 0;
    };
    // SAFETY: CPSUI function pointer and handle from this PROPSHEETUI_INFO;
    // page_callback has the PFNPROPSHEETUI signature and lParam is the id.
    let added = unsafe {
        add(
            info.h_com_prop_sheet,
            CPSFUNC_ADD_PFNPROPSHEETUIW,
            page_callback as *const () as isize,
            id as isize,
        )
    };
    if added <= 0 {
        // CPSUI may already have sent PROPSHEETUI_REASON_DESTROY to
        // page_callback, which removed the entry; removal is idempotent.
        PAGES.unregister(id);
        return 0;
    }
    added
}

/// The connected Rongta printer on the Windows USB port `usb_port`
/// (`USB001`), by its port name, when exactly one printer is on it. Found
/// by enumerating the USB printers, as the GUI does. The old port
/// monitor's registry store is not read.
fn printer_for_usb_port(usb_port: &str) -> Option<String> {
    let printers = rongta_usb::enumerate().ok()?;
    rongta_monreg::record_for_usb_port(
        printers
            .iter()
            .filter_map(|p| Some((p.port_name.as_str(), p.usb_port.as_deref()?))),
        usb_port,
    )
    .map(str::to_string)
}

/// The non-secret values of `port` from the settings profile of the user
/// who opened the page (its file, else the default profile, else the
/// built-in defaults), as canonical text by setting id.
fn stored_values(port: &str) -> std::collections::BTreeMap<String, String> {
    let (settings, _) =
        rongta_app::port_settings_or_defaults(&rongta_app::default_settings_dir(), port);
    rongta_settings::SETTING_DEFS
        .iter()
        .filter(|d| !d.is_secret())
        .filter_map(|d| Some((d.id.to_string(), rongta_monreg::setting_text(settings.get(d.id)?))))
        .collect()
}

/// Printer name and `pPortName` for the `OEMUIPSPARAM`.
///
/// # Safety
/// `param` must be null or point to a valid `OEMUIPSPARAM`.
unsafe fn printer_and_ports(param: *const OemUiPsparam) -> (String, String) {
    if param.is_null() {
        return (String::new(), String::new());
    }
    // SAFETY: guaranteed by the caller; the size is checked before reading
    // beyond the first field.
    unsafe {
        let size = addr_of!((*param).cb_size).read_unaligned() as usize;
        if size < std::mem::size_of::<OemUiPsparam>() {
            return (String::new(), String::new());
        }
        let name = addr_of!((*param).p_printer_name).read_unaligned();
        let handle = addr_of!((*param).h_printer).read_unaligned();
        (ptr_to_string(name), printer_port_list(handle, name))
    }
}

/// `PRINTER_INFO_2.pPortName` of the printer, through UniDrv's handle or,
/// failing that, a handle opened by name.
///
/// # Safety
/// `handle` must be null or a printer handle; `name` null or a valid
/// NUL-terminated string.
unsafe fn printer_port_list(handle: HANDLE, name: *mut u16) -> String {
    if !handle.is_null() {
        // SAFETY: UniDrv's printer handle stays valid for this call.
        if let Some(ports) = unsafe { query_ports(PRINTER_HANDLE { Value: handle }) } {
            return ports;
        }
    }
    if name.is_null() {
        return String::new();
    }
    let mut own = PRINTER_HANDLE::default();
    // SAFETY: valid name and out pointer; default access (USE) suffices.
    if unsafe { OpenPrinterW(name, &mut own, null()) } == 0 {
        return String::new();
    }
    // SAFETY: `own` was just opened and is closed below.
    let ports = unsafe { query_ports(own) };
    // SAFETY: opened above.
    unsafe { ClosePrinter(own) };
    ports.unwrap_or_default()
}

/// # Safety
/// `handle` must be a valid printer handle.
unsafe fn query_ports(handle: PRINTER_HANDLE) -> Option<String> {
    let mut needed = 0u32;
    // SAFETY: size query with a null buffer.
    unsafe { GetPrinterW(handle, 2, null_mut(), 0, &mut needed) };
    // The printer can change between calls; retry a few times.
    for _ in 0..3 {
        if needed == 0 || needed > 1 << 20 {
            return None;
        }
        // u64 storage keeps PRINTER_INFO_2W (pointers) correctly aligned.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
        let size = (buffer.len() * 8) as u32;
        // SAFETY: buffer has `size` writable, 8-byte aligned bytes.
        let ok = unsafe { GetPrinterW(handle, 2, buffer.as_mut_ptr().cast(), size, &mut needed) };
        if ok != 0 {
            // SAFETY: GetPrinterW filled a PRINTER_INFO_2W at the start of
            // the aligned buffer; its strings point into the same buffer.
            return Some(unsafe {
                let info = &*(buffer.as_ptr() as *const PRINTER_INFO_2W);
                ptr_to_string(info.pPortName)
            });
        }
        // SAFETY: trivially safe.
        if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }
    None
}

unsafe extern "system" fn ui_dev_query_print_ex(
    _this: *mut c_void,
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
    _d: *mut c_void,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_device_capabilities(
    _this: *mut c_void,
    _a: *mut c_void,
    _h: HANDLE,
    _name: *mut u16,
    _cap: u16,
    _out: *mut c_void,
    _dm: *mut c_void,
    _oem: *mut c_void,
    _old: u32,
    _result: *mut u32,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_upgrade_printer(
    _this: *mut c_void,
    _level: u32,
    _info: *mut u8,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_printer_event(
    _this: *mut c_void,
    _name: *mut u16,
    _event: i32,
    _flags: u32,
    _param: isize,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_driver_event(
    _this: *mut c_void,
    _event: u32,
    _level: u32,
    _info: *mut u8,
    _param: isize,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_query_color_profile(
    _this: *mut c_void,
    _h: HANDLE,
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
    _mode: u32,
    _data: *mut c_void,
    _size: *mut u32,
    _flags: *mut u32,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_font_installer_dlg_proc(
    _this: *mut c_void,
    _hwnd: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

unsafe extern "system" fn ui_update_external_fonts(
    _this: *mut c_void,
    _printer: HANDLE,
    _heap: HANDLE,
    _cartridges: *mut u16,
) -> Hresult {
    ffi_guard(E_FAIL, || E_NOTIMPL)
}

// ---------------------------------------------------------------------------
// Page table
// ---------------------------------------------------------------------------

/// State of one Rongta property page.
struct PageState {
    target: PortTarget,
    /// Settings may be written: the queue prints to exactly one port of a
    /// connected Rongta printer (or a RongtaUSB port of an earlier version).
    editable: bool,
    info_text: String,
    /// Setting ids in list-box order.
    ids: Mutex<Vec<&'static str>>,
}

/// Every live property page of the process (see [`PageTable`]).
static PAGES: PageTable<PageState> = PageTable::new();

/// The page state of a dialog window, from its window property.
///
/// # Safety
/// `hwnd` must be a window handle (any value is tolerated by `GetPropW`).
unsafe fn window_page(hwnd: HWND) -> Option<Arc<PageState>> {
    // SAFETY: GetPropW only reads the window's property list.
    let value = unsafe { GetPropW(hwnd, PAGE_PROP) } as usize;
    u32::try_from(value)
        .ok()
        .filter(|id| *id != 0)
        .and_then(|id| PAGES.get(id))
}

/// Dialog template, built once and kept for the life of the process
/// (property sheets may create the page dialog long after INIT).
fn dialog_template() -> &'static [u32] {
    static TEMPLATE: OnceLock<Vec<u32>> = OnceLock::new();
    TEMPLATE.get_or_init(build_dialog_words)
}

/// Module handle of this DLL (not of the host EXE).
fn dll_instance() -> HINSTANCE {
    let mut module: HMODULE = null_mut();
    let anchor: unsafe extern "system" fn() -> Hresult = DllCanUnloadNow;
    // SAFETY: FROM_ADDRESS with the address of a function in this DLL;
    // UNCHANGED_REFCOUNT means nothing has to be released.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            anchor as *const () as *const u16,
            &mut module,
        )
    };
    if ok == 0 {
        null_mut()
    } else {
        module
    }
}

// ---------------------------------------------------------------------------
// Property page
// ---------------------------------------------------------------------------

/// CPSUI callback (`PFNPROPSHEETUI`) that adds the property sheet page.
/// `lParamInit` is the page id.
unsafe extern "system" fn page_callback(info: *mut PropsheetUiInfo, lparam: isize) -> i32 {
    ffi_guard(0, || {
        if info.is_null() {
            return 0;
        }
        // SAFETY: CPSUI passes a valid PROPSHEETUI_INFO.
        let info = unsafe { &mut *info };
        let id = id_from_lparam(info.l_param_init);
        let (result, ret) = match info.reason {
            PROPSHEETUI_REASON_INIT => {
                // SAFETY: CPSUI function pointer and handle of this call.
                let added = unsafe { add_property_page(info, id) };
                if added > 0 {
                    (added as usize, 1)
                } else {
                    // CPSUI follows a failed INIT with DESTROY, which
                    // removes the page entry.
                    (0, 0)
                }
            }
            PROPSHEETUI_REASON_DESTROY => {
                if let Some(id) = id {
                    PAGES.unregister(id);
                }
                (1, 1)
            }
            // SAFETY: for SET_RESULT, lParam is a SETRESULT_INFO.
            PROPSHEETUI_REASON_SET_RESULT => (unsafe { set_result_value(lparam) }, 1),
            _ => (1, 1),
        };
        info.result = result;
        ret
    })
}

/// # Safety
/// `info` must be the PROPSHEETUI_INFO of the current CPSUI call.
unsafe fn add_property_page(info: &PropsheetUiInfo, id: Option<u32>) -> isize {
    let (Some(add), Some(id)) = (info.pfn_com_prop_sheet, id) else {
        return 0;
    };
    if PAGES.get(id).is_none() {
        return 0;
    }
    let mut page = PROPSHEETPAGEW {
        dwSize: std::mem::size_of::<PROPSHEETPAGEW>() as u32,
        dwFlags: PSP_DLGINDIRECT | PSP_USETITLE,
        hInstance: dll_instance(),
        pszTitle: windows_sys::core::w!("Rongta"),
        pfnDlgProc: Some(dialog_proc),
        lParam: id as isize,
        ..Default::default()
    };
    // The template is a 'static, DWORD-aligned buffer; comctl32 only reads it.
    page.Anonymous1.pResource = dialog_template().as_ptr() as *mut _;
    // SAFETY: CPSUI copies the PROPSHEETPAGEW during the call.
    unsafe {
        add(
            info.h_com_prop_sheet,
            CPSFUNC_ADD_PROPSHEETPAGEW,
            &page as *const PROPSHEETPAGEW as isize,
            0,
        )
    }
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn set_text(hwnd: HWND, id: i32, text: &str) {
    let text = wide(text);
    // SAFETY: NUL-terminated buffer that outlives the call.
    unsafe { SetDlgItemTextW(hwnd, id, text.as_ptr()) };
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn enable(hwnd: HWND, id: i32, on: bool) {
    // SAFETY: GetDlgItem/EnableWindow tolerate any handle.
    unsafe { EnableWindow(GetDlgItem(hwnd, id), on as i32) };
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn current_index(hwnd: HWND) -> Option<usize> {
    // SAFETY: list-box message on our own control.
    let index = unsafe { SendDlgItemMessageW(hwnd, ID_LIST, LB_GETCURSEL, 0, 0) };
    usize::try_from(index).ok()
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn refresh_list(hwnd: HWND, state: &PageState, keep: Option<usize>) {
    // SAFETY: messages to our own controls; strings outlive the calls.
    unsafe {
        SendDlgItemMessageW(hwnd, ID_LIST, LB_RESETCONTENT, 0, 0);
        let stored: std::collections::BTreeMap<String, String> = match state.target.editable_port()
        {
            Some(port) => stored_values(port),
            None => Default::default(),
        };
        let rows = model::rows(&stored);
        *lock(&state.ids) = rows.iter().map(|row| row.id).collect();
        for row in &rows {
            let text = wide(&format!("{} = {}", row.label, row.display));
            SendDlgItemMessageW(hwnd, ID_LIST, LB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        let count = SendDlgItemMessageW(hwnd, ID_LIST, LB_GETCOUNT, 0, 0).max(0) as usize;
        let index = keep.filter(|i| *i < count).unwrap_or(0);
        SendDlgItemMessageW(hwnd, ID_LIST, LB_SETCURSEL, index, 0);
        load_selected(hwnd, state);
        set_text(hwnd, ID_INFO, &state.info_text);
        enable(hwnd, ID_LIST, true);
    }
}

fn selected_id(state: &PageState, index: Option<usize>) -> Option<&'static str> {
    index.and_then(|i| lock(&state.ids).get(i).copied())
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn load_selected(hwnd: HWND, state: &PageState) {
    // SAFETY: our own dialog.
    let index = unsafe { current_index(hwnd) };
    let Some(id) = selected_id(state, index) else {
        return;
    };
    let Some(setting) = def(id) else {
        return;
    };
    let secret = setting.is_secret();
    // Secrets are write-only and never persisted here: never show a value.
    let value = if secret {
        String::new()
    } else {
        state
            .target
            .editable_port()
            .and_then(|port| stored_values(port).remove(id))
            .unwrap_or_else(|| setting.default.to_string())
    };
    let help = if secret {
        format!(
            "{} This page never stores this value. Use \"Open full tool\" to keep it in your own settings profile; this version cannot send it to the printer.",
            setting.help
        )
    } else {
        setting.help.to_string()
    };
    let writable = state.editable && !secret;
    // SAFETY: our own dialog controls.
    unsafe {
        set_text(hwnd, ID_VALUE, &value);
        set_text(hwnd, ID_HELP, &help);
        enable(hwnd, ID_VALUE, writable);
        enable(hwnd, ID_SET, writable);
    }
}

/// # Safety
/// `hwnd` must be a window handle or null.
unsafe fn message(hwnd: HWND, text: &str, caption: &str, style: u32) {
    let text = wide(text);
    let caption = wide(caption);
    // SAFETY: NUL-terminated buffers that outlive the call.
    unsafe { MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), style) };
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn set_selected(hwnd: HWND, state: &PageState) {
    // SAFETY: our own dialog.
    let index = unsafe { current_index(hwnd) };
    let Some(id) = selected_id(state, index) else {
        return;
    };
    let Some(port) = state.target.editable_port().filter(|_| state.editable) else {
        // SAFETY: our own dialog.
        unsafe { message(hwnd, &state.info_text, "Rongta", MB_OK | MB_ICONWARNING) };
        return;
    };
    if rongta_settings::is_secret(id) {
        // SAFETY: our own dialog.
        unsafe {
            message(
                hwnd,
                "This setting is secret and this page never stores it. Use \"Open full tool\" to keep it in your own settings profile; this version cannot send it to the printer.",
                "Rongta",
                MB_OK | MB_ICONWARNING,
            )
        };
        return;
    }
    let mut buffer = [0u16; 512];
    // SAFETY: buffer of the given length.
    let len = unsafe { GetDlgItemTextW(hwnd, ID_VALUE, buffer.as_mut_ptr(), buffer.len() as i32) };
    let len = usize::try_from(len).unwrap_or(0).min(buffer.len());
    if len >= buffer.len() - 1 {
        // SAFETY: our own dialog.
        unsafe {
            message(
                hwnd,
                "The value is too long.",
                "Invalid value",
                MB_OK | MB_ICONWARNING,
            )
        };
        return;
    }
    let text = String::from_utf16_lossy(&buffer[..len]);
    if let Err(error) = parse_value(id, &text) {
        // SAFETY: our own dialog.
        unsafe { message(hwnd, &error, "Invalid value", MB_OK | MB_ICONWARNING) };
        return;
    }
    match rongta_app::save_port_setting(&rongta_app::default_settings_dir(), port, id, &text) {
        // SAFETY: our own dialog.
        Ok(_) => unsafe { refresh_list(hwnd, state, index) },
        Err(error) => {
            let text = format!("The setting could not be stored: {error}");
            // SAFETY: our own dialog.
            unsafe { message(hwnd, &text, "Rongta", MB_OK | MB_ICONWARNING) };
        }
    }
}

// ---------------------------------------------------------------------------
// Launching the full tool
// ---------------------------------------------------------------------------

/// Owned kernel handle.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and valid.
        unsafe { CloseHandle(self.0) };
    }
}

/// Memory returned by an API that must be released with `LocalFree`.
struct LocalMem(*mut c_void);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: allocated by the API with LocalAlloc.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// `%ProgramFiles%` from the known-folder API (never from the environment,
/// which the user controls).
fn program_files() -> io::Result<String> {
    let mut path: PWSTR = null_mut();
    // SAFETY: valid GUID and out pointer; the result is freed below.
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_ProgramFiles,
            KF_FLAG_DEFAULT as u32,
            null_mut(),
            &mut path,
        )
    };
    // SAFETY: path is a NUL-terminated string when hr is S_OK.
    let text = (hr == S_OK).then(|| unsafe { ptr_to_string(path) });
    // SAFETY: CoTaskMemFree accepts null and must be called in every case.
    unsafe { CoTaskMemFree(path as *const c_void) };
    text.ok_or_else(|| io::Error::other(format!("Program Files folder not available (0x{hr:08X})")))
}

/// Open a file or directory for inspection without following reparse
/// points, and pin it until the handle is closed.
///
/// NT enforces share modes only against handles that hold data access
/// (read, write, execute or delete), so both handles request data access:
///
/// * the executable is opened with `FILE_READ_DATA | FILE_EXECUTE` and
///   shared for reading only, so nobody can open it for writing or for
///   `DELETE` (which a rename or delete needs) while it is open, and the
///   open itself fails if someone already holds such a handle.
///   `CreateProcessW`'s own open (execute, sharing read and delete) is
///   compatible with it;
/// * the folder is opened with `FILE_LIST_DIRECTORY` and shared for reading
///   and writing but not deleting, so it cannot be renamed or deleted while
///   other files in it stay usable.
fn open_for_check(path: &str, directory: bool) -> io::Result<Handle> {
    let name = wide(path);
    let (access, share, flags) = if directory {
        (
            FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    } else {
        (
            FILE_READ_DATA | FILE_EXECUTE | READ_CONTROL | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ,
            FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    // SAFETY: NUL-terminated path; the handle is owned by the returned value.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            share,
            null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(Handle(handle))
    }
}

/// SID as an `S-1-...` string.
///
/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_string(sid: PSID) -> Option<String> {
    let mut text: PWSTR = null_mut();
    // SAFETY: valid SID; the string is freed with LocalFree.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
        return None;
    }
    let _free = LocalMem(text.cast());
    // SAFETY: NUL-terminated string from ConvertSidToStringSidW.
    Some(unsafe { ptr_to_string(text) })
}

/// Check that a handle's object is not a reparse point, has the expected
/// type, is owned by SYSTEM/Administrators/TrustedInstaller and that its
/// DACL lets nobody else write to it.
fn check_object(handle: &Handle, path: &str, directory: bool) -> Result<(), String> {
    // SAFETY: plain-data Win32 struct for which all-zero is valid.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle and out pointer.
    if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
        return Err(format!("{path}: {}", io::Error::last_os_error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!("{path} is a link or junction."));
    }
    if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return Err(format!("{path} has the wrong type."));
    }

    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid handle; the descriptor is freed by LocalMem and owner
    // and dacl point into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    let _free = LocalMem(descriptor);
    if rc != 0 {
        return Err(format!(
            "{path}: {}",
            io::Error::from_raw_os_error(rc as i32)
        ));
    }
    // SAFETY: owner points into the descriptor.
    let owner_sid = (!owner.is_null())
        .then(|| unsafe { sid_string(owner) })
        .flatten();
    if !owner_sid.as_deref().is_some_and(policy::is_trusted_sid) {
        return Err(format!(
            "{path} is owned by {}, not by the administrators.",
            owner_sid.as_deref().unwrap_or("an unknown account")
        ));
    }
    if dacl.is_null() {
        return Err(format!("{path} has no access control list."));
    }
    // SAFETY: plain-data Win32 struct for which all-zero is valid.
    let mut sizes: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: valid ACL and correctly sized out buffer.
    if unsafe {
        GetAclInformation(
            dacl,
            (&mut sizes as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return Err(format!("{path}: {}", io::Error::last_os_error()));
    }
    for index in 0..sizes.AceCount {
        let mut ace: *mut c_void = null_mut();
        // SAFETY: index < AceCount; ace points into the ACL.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
            return Err(format!("{path}: unreadable access control entry."));
        }
        // SAFETY: every ACE starts with ACE_HEADER followed by the access
        // mask; a plain allow ACE has its SID right after the mask.
        let (header, mask) = unsafe {
            let header = (ace as *const ACE_HEADER).read_unaligned();
            let mask = (ace.cast::<u8>().add(4) as *const u32).read_unaligned();
            (header, mask)
        };
        // The SID is read only when the whole SID lies inside the ACE (the
        // shared rule's size check). The SubAuthorityCount byte at offset 9
        // is read only when the ACE has at least 16 bytes.
        let sid = if header.AceType == policy::ACE_ACCESS_ALLOWED
            && header.AceSize >= 16
            // SAFETY: AceSize >= 16 was checked first, so offset 9 is inside the ACE.
            && rongta_usb::trust::allow_ace_sid_fits(header.AceSize, unsafe {
                *ace.cast::<u8>().add(9)
            }) {
            // SAFETY: SidStart of ACCESS_ALLOWED_ACE (offset 8), and the
            // whole SID lies inside the ACE (checked above).
            unsafe { sid_string(ace.cast::<u8>().add(8) as PSID) }
        } else {
            None
        };
        if policy::ace_grants_untrusted_write(header.AceType, header.AceFlags, mask, sid.as_deref())
        {
            return Err(format!(
                "{path} can be modified by {}.",
                sid.as_deref().unwrap_or("other accounts")
            ));
        }
    }
    Ok(())
}

/// Start `wrongta-gui.exe` from `%ProgramFiles%\Wrongta`, after checking that
/// the folder and the executable are real files (no links), owned by and
/// writable only by administrators/SYSTEM. The folder and the executable
/// stay open (see [`open_for_check`]) until the process has been created,
/// so between the check and the launch the executable cannot be written,
/// renamed or deleted and the folder cannot be renamed or deleted. The
/// folder handle shares writing: changes inside the folder are excluded
/// only by the verified DACL, not by the open handle.
fn launch_gui() -> Result<(), String> {
    let base = program_files().map_err(|e| e.to_string())?;
    let (dir, exe) = policy::gui_location(&base)
        .ok_or_else(|| format!("Unexpected Program Files folder {base:?}."))?;
    let dir_handle = open_for_check(&dir, true)
        .map_err(|e| format!("The Wrongta tool is not installed in {dir} ({e})."))?;
    check_object(&dir_handle, &dir, true)?;
    let exe_handle =
        open_for_check(&exe, false).map_err(|e| format!("{exe} could not be opened ({e})."))?;
    check_object(&exe_handle, &exe, false)?;

    let application = wide(&exe);
    let mut command_line = wide(&format!("\"{exe}\""));
    let directory = wide(&dir);
    // SAFETY: plain-data Win32 struct for which all-zero is valid.
    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    // SAFETY: plain-data Win32 struct for which all-zero is valid.
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: absolute application path (no search), mutable command line
    // buffer, NUL-terminated directory, valid in/out structures.
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            null(),
            null(),
            0,
            0,
            null(),
            directory.as_ptr(),
            &startup,
            &mut process,
        )
    };
    if ok == 0 {
        return Err(format!(
            "{exe} could not be started ({}).",
            io::Error::last_os_error()
        ));
    }
    drop(Handle(process.hThread));
    drop(Handle(process.hProcess));
    drop(exe_handle);
    drop(dir_handle);
    Ok(())
}

/// # Safety
/// `hwnd` must be the page dialog.
unsafe fn open_gui(hwnd: HWND) {
    if let Err(error) = launch_gui() {
        // SAFETY: our own dialog.
        unsafe {
            message(
                hwnd,
                &format!("The Wrongta tool was not started.\n\n{error}"),
                "Rongta",
                MB_OK | MB_ICONWARNING,
            )
        };
    }
}

// ---------------------------------------------------------------------------
// Dialog procedure
// ---------------------------------------------------------------------------

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    message_id: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: called by Windows for our page dialog.
    ffi_guard(0, || unsafe {
        handle_message(hwnd, message_id, wparam, lparam)
    })
}

/// # Safety
/// Must be called from the dialog procedure with Windows' arguments.
unsafe fn handle_message(hwnd: HWND, message_id: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    match message_id {
        WM_INITDIALOG => {
            // For a property sheet page, lParam is the PROPSHEETPAGEW the
            // page was created from (comctl32's copy); its lParam field
            // holds our page id.
            let psp = lparam as *const PROPSHEETPAGEW;
            let candidate = (!psp.is_null())
                // SAFETY: Windows passes a readable PROPSHEETPAGEW copy.
                .then(|| unsafe { addr_of!((*psp).lParam).read_unaligned() });
            match PAGES.bind(candidate) {
                Some((id, state)) => {
                    // SAFETY: our dialog; the property is removed in WM_DESTROY.
                    unsafe {
                        SetPropW(hwnd, PAGE_PROP, id as usize as HANDLE);
                        refresh_list(hwnd, &state, None);
                    }
                }
                None => {
                    // SAFETY: our dialog.
                    unsafe {
                        set_text(
                            hwnd,
                            ID_INFO,
                            "Internal error: the page data was not found.",
                        );
                        for control in [ID_LIST, ID_VALUE, ID_SET, ID_RELOAD] {
                            enable(hwnd, control, false);
                        }
                    }
                }
            }
            1
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            if (id, code) == (ID_OPEN, BN_CLICKED) {
                // SAFETY: our dialog.
                unsafe { open_gui(hwnd) };
                return 1;
            }
            // SAFETY: our dialog.
            let Some(state) = (unsafe { window_page(hwnd) }) else {
                return 0;
            };
            // SAFETY: our dialog; `state` is kept alive by the Arc even if
            // the page is unregistered meanwhile.
            unsafe {
                match (id, code) {
                    (ID_LIST, LBN_SELCHANGE) => {
                        load_selected(hwnd, &state);
                        1
                    }
                    (ID_SET, BN_CLICKED) => {
                        set_selected(hwnd, &state);
                        1
                    }
                    (ID_RELOAD, BN_CLICKED) => {
                        let index = current_index(hwnd);
                        refresh_list(hwnd, &state, index);
                        1
                    }
                    _ => 0,
                }
            }
        }
        WM_DESTROY => {
            // The page entry itself is owned by the CPSUI callback and
            // removed at PROPSHEETUI_REASON_DESTROY.
            // SAFETY: our dialog.
            unsafe { RemovePropW(hwnd, PAGE_PROP) };
            0
        }
        _ => 0,
    }
}
