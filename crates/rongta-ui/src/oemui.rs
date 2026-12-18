//! COM server and CPSUI property page for the Rongta OEM UI plug-in.

#![allow(non_snake_case)]
#![allow(dangerous_implicit_autorefs)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM};
use windows_sys::Win32::Graphics::Printing::{
    ClosePrinter, GetPrinterW, OpenPrinterW, PRINTER_HANDLE, PRINTER_INFO_2W,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
use windows_sys::Win32::UI::Controls::{PROPSHEETPAGEW, PSP_DLGINDIRECT, PSP_USETITLE};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetDlgItemTextW, GetWindowLongPtrW, MessageBoxW, SendDlgItemMessageW, SetDlgItemTextW,
    SetWindowLongPtrW, BN_CLICKED, GWLP_USERDATA, LBN_SELCHANGE, LB_ADDSTRING, LB_GETCURSEL,
    LB_RESETCONTENT, LB_SETCURSEL, MB_ICONWARNING, MB_OK, SW_SHOWNORMAL, WM_COMMAND, WM_DESTROY,
    WM_INITDIALOG,
};

use rongta_settings::{def, parse_value, SettingValue};

use crate::model;
use crate::template::{
    build_dialog, ID_HELP, ID_INFO, ID_LIST, ID_OPEN, ID_RELOAD, ID_SET, ID_VALUE,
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
const CPSFUNC_ADD_PROPSHEETPAGEW: u32 = 1;
const CPSFUNC_ADD_PFNPROPSHEETUIW: u32 = 5;

/// `PROPSHEETUI_INFO` from compstui.h.
#[repr(C)]
pub struct PropsheetUiInfo {
    pub cb_size: u16,
    pub version: u16,
    pub flags: u16,
    pub reason: u16,
    pub h_com_prop_sheet: HANDLE,
    pub pfn_com_prop_sheet: Option<unsafe extern "system" fn(HANDLE, u32, isize, isize) -> isize>,
    pub l_param_init: isize,
    pub user_data: usize,
    pub result: usize,
}

/// `PROPSHEETUI_INFO_HEADER` from compstui.h.
#[repr(C)]
struct PropsheetUiInfoHeader {
    cb_size: u16,
    flags: u16,
    p_title: *mut u16,
    h_wnd_parent: HWND,
    h_inst: HANDLE,
    icon: usize,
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

fn guid_eq(a: *const GUID, b: *const GUID) -> bool {
    if a.is_null() || b.is_null() {
        return false;
    }
    unsafe {
        (*a).data1 == (*b).data1
            && (*a).data2 == (*b).data2
            && (*a).data3 == (*b).data3
            && (*a).data4 == (*b).data4
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

unsafe fn ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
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
    refs: AtomicU32,
}

static CLASS_FACTORY_VTBL: IClassFactoryVtbl = IClassFactoryVtbl {
    query_interface: cf_query_interface,
    add_ref: cf_add_ref,
    release: cf_release,
    create_instance: cf_create_instance,
    lock_server: cf_lock_server,
};

static CLASS_FACTORY: ClassFactory = ClassFactory {
    vtbl: &CLASS_FACTORY_VTBL,
    refs: AtomicU32::new(1),
};

static LIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn cf_query_interface(
    this: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_ICLASSFACTORY) {
        *ppv = this;
        cf_add_ref(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn cf_add_ref(_this: *mut c_void) -> u32 {
    CLASS_FACTORY.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn cf_release(_this: *mut c_void) -> u32 {
    CLASS_FACTORY.refs.fetch_sub(1, Ordering::SeqCst) - 1
}

unsafe extern "system" fn cf_create_instance(
    _this: *mut c_void,
    outer: *mut c_void,
    riid: *const GUID,
    ppv: *mut *mut c_void,
) -> Hresult {
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    if ppv.is_null() {
        return E_POINTER;
    }
    let object = Box::into_raw(Box::new(OemUi {
        vtbl: &OEM_UI_VTBL,
        refs: AtomicU32::new(1),
    }));
    LIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
    let hr = ui_query_interface(object as *mut c_void, riid, ppv);
    ui_release(object as *mut c_void);
    hr
}

unsafe extern "system" fn cf_lock_server(_this: *mut c_void, _lock: i32) -> Hresult {
    S_OK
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
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if !guid_eq(clsid, &CLSID_OEMUI) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    cf_query_interface(&CLASS_FACTORY as *const _ as *mut c_void, iid, ppv)
}

/// Entry point used by the driver to decide whether the DLL may be unloaded.
///
/// # Safety
/// Called by the COM loader; it only touches process-global atomics.
#[no_mangle]
pub unsafe extern "system" fn DllCanUnloadNow() -> Hresult {
    if LIVE_OBJECTS.load(Ordering::SeqCst) == 0 {
        S_OK
    } else {
        S_FALSE
    }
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
    if ppv.is_null() {
        return E_POINTER;
    }
    *ppv = null_mut();
    if guid_eq(riid, &IID_IUNKNOWN) || guid_eq(riid, &IID_IPRINTOEMUI) {
        *ppv = this;
        ui_add_ref(this);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "system" fn ui_add_ref(this: *mut c_void) -> u32 {
    let object = &*(this as *const OemUi);
    object.refs.fetch_add(1, Ordering::SeqCst) + 1
}

unsafe extern "system" fn ui_release(this: *mut c_void) -> u32 {
    let object = &*(this as *const OemUi);
    let left = object.refs.fetch_sub(1, Ordering::SeqCst) - 1;
    if left == 0 {
        drop(Box::from_raw(this as *mut OemUi));
        LIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
    }
    left
}

unsafe extern "system" fn ui_get_info(
    _this: *mut c_void,
    mode: u32,
    buffer: *mut c_void,
    size: u32,
    needed: *mut u32,
) -> Hresult {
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
    *needed = 4;
    if buffer.is_null() {
        return S_OK;
    }
    if size < 4 {
        return E_FAIL;
    }
    *(buffer as *mut u32) = value;
    S_OK
}

unsafe extern "system" fn ui_dev_mode(
    _this: *mut c_void,
    _mode: u32,
    _param: *mut c_void,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_publish_driver_interface(
    _this: *mut c_void,
    _driver: *mut c_void,
) -> Hresult {
    S_OK
}

unsafe extern "system" fn ui_common_ui_prop(
    _this: *mut c_void,
    _mode: u32,
    _param: *mut c_void,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_document_property_sheets(
    _this: *mut c_void,
    _info: *mut PropsheetUiInfo,
    _lparam: isize,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_device_property_sheets(
    _this: *mut c_void,
    info: *mut PropsheetUiInfo,
    lparam: isize,
) -> Hresult {
    if info.is_null() {
        return 0;
    }
    let info = &mut *info;
    match info.reason {
        PROPSHEETUI_REASON_INIT => {
            let param = info.l_param_init as *const OemUiPsparam;
            let (printer, port) = if param.is_null() {
                (String::new(), String::new())
            } else {
                let printer = ptr_to_string((*param).p_printer_name);
                let port = printer_port((*param).p_printer_name);
                (printer, port)
            };
            let data = Box::into_raw(Box::new(PageData {
                printer,
                port,
                template: build_dialog(),
                ids: Vec::new(),
                refs: 1,
            }));
            let Some(add) = info.pfn_com_prop_sheet else {
                release_page(data);
                return 0;
            };
            let added = add(
                info.h_com_prop_sheet,
                CPSFUNC_ADD_PFNPROPSHEETUIW,
                page_callback as *const () as isize,
                data as isize,
            );
            if added == 0 {
                release_page(data);
                return 0;
            }
            1
        }
        PROPSHEETUI_REASON_GET_INFO_HEADER => {
            let header = lparam as *mut PropsheetUiInfoHeader;
            if !header.is_null() {
                (*header).p_title = windows_sys::core::w!("Rongta Settings") as *mut u16;
            }
            1
        }
        PROPSHEETUI_REASON_DESTROY => 1,
        _ => 0,
    }
}

unsafe extern "system" fn ui_dev_query_print_ex(
    _this: *mut c_void,
    _a: *mut c_void,
    _b: *mut c_void,
    _c: *mut c_void,
    _d: *mut c_void,
) -> Hresult {
    E_NOTIMPL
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
    E_NOTIMPL
}

unsafe extern "system" fn ui_upgrade_printer(
    _this: *mut c_void,
    _level: u32,
    _info: *mut u8,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_printer_event(
    _this: *mut c_void,
    _name: *mut u16,
    _event: i32,
    _flags: u32,
    _param: isize,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_driver_event(
    _this: *mut c_void,
    _event: u32,
    _level: u32,
    _info: *mut u8,
    _param: isize,
) -> Hresult {
    E_NOTIMPL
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
    E_NOTIMPL
}

unsafe extern "system" fn ui_font_installer_dlg_proc(
    _this: *mut c_void,
    _hwnd: HWND,
    _msg: u32,
    _wparam: usize,
    _lparam: isize,
) -> Hresult {
    E_NOTIMPL
}

unsafe extern "system" fn ui_update_external_fonts(
    _this: *mut c_void,
    _printer: HANDLE,
    _heap: HANDLE,
    _cartridges: *mut u16,
) -> Hresult {
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// Property page
// ---------------------------------------------------------------------------

/// State shared by the CPSUI callback and the dialog procedure.
struct PageData {
    printer: String,
    port: String,
    template: Vec<u8>,
    /// Setting ids in list-box order.
    ids: Vec<String>,
    refs: u32,
}

unsafe fn release_page(data: *mut PageData) {
    if data.is_null() {
        return;
    }
    (*data).refs -= 1;
    if (*data).refs == 0 {
        drop(Box::from_raw(data));
    }
}

/// Resolve the printer's port through the spooler.
unsafe fn printer_port(printer_name: *mut u16) -> String {
    if printer_name.is_null() {
        return String::new();
    }
    let mut handle = PRINTER_HANDLE::default();
    if OpenPrinterW(printer_name, &mut handle, null()) == 0 {
        return String::new();
    }
    let mut needed = 0u32;
    GetPrinterW(handle, 2, null_mut(), 0, &mut needed);
    let mut port = String::new();
    if needed > 0 {
        let mut buffer = vec![0u8; needed as usize];
        if GetPrinterW(handle, 2, buffer.as_mut_ptr(), needed, &mut needed) != 0 {
            let info = &*(buffer.as_ptr() as *const PRINTER_INFO_2W);
            if !info.pPortName.is_null() {
                port = ptr_to_string(info.pPortName);
            }
        }
    }
    ClosePrinter(handle);
    port
}

/// CPSUI callback used to add the property sheet page.
unsafe extern "system" fn page_callback(info: *mut PropsheetUiInfo, _lparam: isize) -> i32 {
    if info.is_null() {
        return 0;
    }
    let info = &mut *info;
    let data = info.l_param_init as *mut PageData;
    match info.reason {
        PROPSHEETUI_REASON_INIT => {
            let Some(add) = info.pfn_com_prop_sheet else {
                return 0;
            };
            let mut page = PROPSHEETPAGEW {
                dwSize: std::mem::size_of::<PROPSHEETPAGEW>() as u32,
                dwFlags: PSP_DLGINDIRECT | PSP_USETITLE,
                hInstance: GetModuleHandleW(null()) as _,
                pszTitle: windows_sys::core::w!("Rongta"),
                pfnDlgProc: Some(dialog_proc),
                lParam: data as isize,
                ..Default::default()
            };
            page.Anonymous1.pResource = (*data).template.as_mut_ptr() as *mut _;
            let added = add(
                info.h_com_prop_sheet,
                CPSFUNC_ADD_PROPSHEETPAGEW,
                &page as *const _ as isize,
                0,
            );
            if added == 0 {
                0
            } else {
                1
            }
        }
        PROPSHEETUI_REASON_DESTROY => {
            release_page(data);
            1
        }
        _ => 1,
    }
}

unsafe fn refresh_list(hwnd: HWND, data: *mut PageData) {
    SendDlgItemMessageW(hwnd, ID_LIST, LB_RESETCONTENT, 0, 0);
    let stored: std::collections::BTreeMap<String, String> = if (*data).port.is_empty() {
        Default::default()
    } else {
        rongta_mon::registry::list_settings(&(*data).port)
            .into_iter()
            .collect()
    };
    let rows = model::rows(&stored);
    (*data).ids = rows.iter().map(|row| row.id.to_string()).collect();
    for row in &rows {
        let text = wide(&format!("{} = {}", row.label, row.display));
        SendDlgItemMessageW(hwnd, ID_LIST, LB_ADDSTRING, 0, text.as_ptr() as isize);
    }
    SendDlgItemMessageW(hwnd, ID_LIST, LB_SETCURSEL, 0, 0);
    load_selected(hwnd, data);
    let info = if (*data).port.is_empty() {
        format!("{}: no RongtaUSB port found.", (*data).printer)
    } else {
        format!("{} - port {}", (*data).printer, (*data).port)
    };
    let info = wide(&info);
    SetDlgItemTextW(hwnd, ID_INFO, info.as_ptr());
}

unsafe fn load_selected(hwnd: HWND, data: *mut PageData) {
    let index = SendDlgItemMessageW(hwnd, ID_LIST, LB_GETCURSEL, 0, 0);
    if index < 0 {
        return;
    }
    let Some(id) = (*data).ids.get(index as usize).cloned() else {
        return;
    };
    let value = rongta_mon::registry::load_setting(&(*data).port, &id)
        .or_else(|| def(&id).map(|d| d.default.to_string()))
        .unwrap_or_default();
    let value = wide(&value);
    SetDlgItemTextW(hwnd, ID_VALUE, value.as_ptr());
    let help = def(&id).map(|d| d.help).unwrap_or("");
    let help = wide(help);
    SetDlgItemTextW(hwnd, ID_HELP, help.as_ptr());
}

unsafe fn message(hwnd: HWND, text: &str, caption: &str, style: u32) {
    let text = wide(text);
    let caption = wide(caption);
    MessageBoxW(hwnd, text.as_ptr(), caption.as_ptr(), style);
}

unsafe fn set_selected(hwnd: HWND, data: *mut PageData) {
    let index = SendDlgItemMessageW(hwnd, ID_LIST, LB_GETCURSEL, 0, 0);
    if index < 0 {
        return;
    }
    let Some(id) = (*data).ids.get(index as usize).cloned() else {
        return;
    };
    let mut buffer = [0u16; 512];
    let len = GetDlgItemTextW(hwnd, ID_VALUE, buffer.as_mut_ptr(), buffer.len() as i32);
    let text = String::from_utf16_lossy(&buffer[..len as usize]);
    match parse_value(&id, &text) {
        Ok(value) => {
            let raw = match value {
                SettingValue::Bool(b) => {
                    if b {
                        "1".to_string()
                    } else {
                        "0".to_string()
                    }
                }
                SettingValue::Number(n) => n.to_string(),
                SettingValue::Text(s) => s,
            };
            if (*data).port.is_empty() {
                message(
                    hwnd,
                    "This printer is not on a RongtaUSB port.",
                    "Rongta",
                    MB_OK,
                );
            } else if rongta_mon::registry::save_setting(&(*data).port, &id, &raw) {
                refresh_list(hwnd, data);
            } else {
                message(
                    hwnd,
                    "The setting could not be stored. Run printer properties as administrator.",
                    "Rongta",
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
        Err(error) => message(hwnd, &error, "Invalid value", MB_OK | MB_ICONWARNING),
    }
}

/// Path of `rongta-gui.exe`, preferring the copy next to this DLL.
unsafe fn gui_path() -> String {
    if let Some(path) = rongta_mon::registry::load_global("ToolPath") {
        if std::path::Path::new(&path).exists() {
            return path;
        }
    }
    let mut buffer = [0u16; 1024];
    let len = GetModuleFileNameW(
        GetModuleHandleW(null()),
        buffer.as_mut_ptr(),
        buffer.len() as u32,
    );
    if len > 0 && (len as usize) < buffer.len() {
        let dll = String::from_utf16_lossy(&buffer[..len as usize]);
        if let Some(dir) = std::path::Path::new(&dll).parent() {
            let candidate = dir.join("rongta-gui.exe");
            if candidate.exists() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    "rongta-gui.exe".into()
}

unsafe fn open_gui(hwnd: HWND) {
    let operation = wide("open");
    let file = wide(&gui_path());
    let result = ShellExecuteW(
        hwnd,
        operation.as_ptr(),
        file.as_ptr(),
        null(),
        null(),
        SW_SHOWNORMAL,
    );
    if result as isize <= 32 {
        message(
            hwnd,
            "rongta-gui.exe was not found next to the driver.",
            "Rongta",
            MB_OK | MB_ICONWARNING,
        );
    }
}

unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    message_id: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    match message_id {
        WM_INITDIALOG => {
            let data = lparam as *mut PageData;
            if data.is_null() {
                return 0;
            }
            (*data).refs += 1;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, data as usize as _);
            refresh_list(hwnd, data);
            1
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as i32;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize as *mut PageData;
            if data.is_null() {
                return 0;
            }
            match (id, code) {
                (ID_LIST, LBN_SELCHANGE) => {
                    load_selected(hwnd, data);
                    1
                }
                (ID_SET, BN_CLICKED) => {
                    set_selected(hwnd, data);
                    1
                }
                (ID_RELOAD, BN_CLICKED) => {
                    refresh_list(hwnd, data);
                    1
                }
                (ID_OPEN, BN_CLICKED) => {
                    open_gui(hwnd);
                    1
                }
                _ => 0,
            }
        }
        WM_DESTROY => {
            let data = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize as *mut PageData;
            if !data.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                release_page(data);
            }
            1
        }
        _ => 0,
    }
}
