//! Tests of the COM server, the CPSUI callbacks and the dialog, called
//! through the same pointers Windows uses, with a stand-in for CPSUI. No
//! printer or driver is involved, and the settings profile is one in a
//! temporary folder.

use std::mem::zeroed;
use std::sync::MutexGuard;

use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateDialogIndirectParamW, DestroyWindow, EndDialog, GetDesktopWindow,
    GetWindowLongPtrW, SendMessageW, SetWindowsHookExW, UnhookWindowsHookEx, DLGTEMPLATE,
    HCBT_ACTIVATE, IDNO, IDOK, WH_CBT,
};

use super::*;

/// The reference counts and the page table belong to the process, so only
/// one test may use them at a time.
fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    lock(&SERIAL)
}

fn can_unload() -> bool {
    // SAFETY: touches only the state of this process.
    unsafe { DllCanUnloadNow() == S_OK }
}

/// A class factory reference from the DLL's entry point.
fn class_factory() -> *mut c_void {
    let mut factory = null_mut();
    // SAFETY: valid GUIDs and a valid out pointer.
    let hr = unsafe { DllGetClassObject(&CLSID_OEMUI, &IID_ICLASSFACTORY, &mut factory) };
    assert_eq!(hr, S_OK);
    factory
}

/// The vtable of an object, read as a COM client does.
///
/// # Safety
/// `object` must be a live object whose first field points to a `T`.
unsafe fn vtbl<T>(object: *mut c_void) -> &'static T {
    // SAFETY: guaranteed by the caller; the vtables are statics.
    unsafe { &**object.cast::<*const T>() }
}

/// A new `IPrintOemUI` with one reference.
fn oem_ui() -> *mut c_void {
    let factory = class_factory();
    let mut object = null_mut();
    // SAFETY: a live class factory, released once.
    unsafe {
        let methods: &IClassFactoryVtbl = vtbl(factory);
        let hr = (methods.create_instance)(factory, null_mut(), &IID_IPRINTOEMUI, &mut object);
        assert_eq!(hr, S_OK);
        (methods.release)(factory);
    }
    object
}

#[test]
fn the_class_factory_makes_objects_that_free_themselves() {
    let _serial = serial();
    assert!(can_unload());
    // Not null, so that a refusal has to clear it.
    let mut out = null_mut::<c_void>().wrapping_byte_add(1);
    // SAFETY: valid arguments, or null where the function must refuse it.
    unsafe {
        assert_eq!(
            DllGetClassObject(&CLSID_OEMUI, &IID_ICLASSFACTORY, null_mut()),
            E_POINTER
        );
        let other = DllGetClassObject(&IID_IUNKNOWN, &IID_ICLASSFACTORY, &mut out);
        assert_eq!((other, out), (CLASS_E_CLASSNOTAVAILABLE, null_mut()));
        let other = DllGetClassObject(&CLSID_OEMUI, &IID_IPRINTOEMUI, &mut out);
        assert_eq!((other, out), (E_NOINTERFACE, null_mut()));
    }
    assert!(can_unload());

    let factory = class_factory();
    assert!(!can_unload());
    // SAFETY: a live class factory and objects, each released as often as
    // it was referenced.
    unsafe {
        let methods: &IClassFactoryVtbl = vtbl(factory);
        let create = methods.create_instance;
        assert_eq!(
            create(factory, factory, &IID_IUNKNOWN, &mut out),
            CLASS_E_NOAGGREGATION
        );
        assert_eq!(
            create(factory, null_mut(), &CLSID_OEMUI, &mut out),
            E_NOINTERFACE
        );
        assert!(out.is_null());
        assert_eq!((methods.lock_server)(factory, 1), S_OK);
        assert_eq!((methods.release)(factory), 0);
        assert!(!can_unload(), "a server lock keeps the DLL loaded");
        assert_eq!((methods.lock_server)(factory, 0), S_OK);
    }
    assert!(can_unload(), "the refused objects were freed");

    let object = oem_ui();
    assert!(!can_unload());
    // SAFETY: as above.
    unsafe {
        let methods: &IPrintOemUiVtbl = vtbl(object);
        assert_eq!(
            (methods.query_interface)(object, &IID_IUNKNOWN, &mut out),
            S_OK
        );
        assert_eq!(out, object);
        assert_eq!((methods.add_ref)(object), 3);
        assert_eq!(
            (methods.query_interface)(object, &IID_ICLASSFACTORY, &mut out),
            E_NOINTERFACE
        );
        assert!(out.is_null());
        for left in [2, 1, 0] {
            assert_eq!((methods.release)(object), left);
        }
    }
    assert!(can_unload());
}

#[test]
fn get_info_answers_what_unidrv_asks() {
    let _serial = serial();
    let object = oem_ui();
    // SAFETY: a live object; buffers of the sizes passed, or null.
    unsafe {
        let get_info = vtbl::<IPrintOemUiVtbl>(object).get_info;
        let mut value = 0u32;
        let buffer = (&raw mut value).cast::<c_void>();
        for (mode, expected) in [
            (OEMGI_GETSIGNATURE, SIGNATURE),
            (OEMGI_GETINTERFACEVERSION, INTERFACE_VERSION),
            (OEMGI_GETVERSION, PLUGIN_VERSION),
            (OEMGI_GETREQUESTEDHELPERINTERFACES, 0),
        ] {
            let mut needed = 0;
            assert_eq!(get_info(object, mode, null_mut(), 0, &mut needed), S_OK);
            assert_eq!(needed, 4);
            value = 0xDEAD;
            assert_eq!(get_info(object, mode, buffer, 3, &mut needed), E_FAIL);
            assert_eq!(value, 0xDEAD, "a short buffer is not written");
            assert_eq!(get_info(object, mode, buffer, 4, &mut needed), S_OK);
            assert_eq!(value, expected);
            assert_eq!(get_info(object, mode, buffer, 4, null_mut()), E_POINTER);
        }
        let mut needed = 0;
        assert_eq!(get_info(object, 99, buffer, 4, &mut needed), E_NOTIMPL);
        (vtbl::<IPrintOemUiVtbl>(object).release)(object);
    }
    assert!(can_unload());
}

/// What the stand-in for CPSUI was asked to add.
#[derive(Default)]
struct Cpsui {
    refuse: bool,
    /// `PFNPROPSHEETUI` and its `lParam`.
    callback: Option<(isize, isize)>,
    page: Option<PROPSHEETPAGEW>,
}

/// `PFNCOMPROPSHEET`, with a [`Cpsui`] as handle.
unsafe extern "system" fn com_prop_sheet(
    handle: HANDLE,
    function: u32,
    param1: isize,
    param2: isize,
) -> isize {
    // SAFETY: `property_info` passes a live `Cpsui`, used by one thread.
    let cpsui = unsafe { &mut *handle.cast::<Cpsui>() };
    if cpsui.refuse {
        return 0;
    }
    match function {
        CPSFUNC_ADD_PFNPROPSHEETUIW => cpsui.callback = Some((param1, param2)),
        CPSFUNC_ADD_PROPSHEETPAGEW => {
            // SAFETY: param1 is the PROPSHEETPAGEW of this call.
            cpsui.page = Some(unsafe { *(param1 as *const PROPSHEETPAGEW) });
        }
        other => panic!("unexpected function {other}"),
    }
    7
}

fn property_info(cpsui: &mut Cpsui, reason: u16, param: isize) -> PropsheetUiInfo {
    PropsheetUiInfo {
        cb_size: size_of::<PropsheetUiInfo>() as u16,
        version: 0x0100,
        flags: 1,
        reason,
        h_com_prop_sheet: (&raw mut *cpsui).cast(),
        pfn_com_prop_sheet: Some(com_prop_sheet),
        l_param_init: param,
        user_data: 0,
        result: 99,
    }
}

/// `DevicePropertySheets(INIT)` for a queue on another computer, which needs
/// no lookup of a port. Returns the HRESULT and `Result`.
fn init_device_page(cpsui: &mut Cpsui) -> (Hresult, usize) {
    let mut name = wide(r"\\server\Receipt");
    // SAFETY: plain data, for which zero is valid.
    let mut param: OemUiPsparam = unsafe { zeroed() };
    param.cb_size = size_of::<OemUiPsparam>() as u32;
    param.p_printer_name = name.as_mut_ptr();
    let mut info = property_info(cpsui, PROPSHEETUI_REASON_INIT, (&raw const param) as isize);
    let object = oem_ui();
    // SAFETY: a live object and the structures of a CPSUI call.
    let hr = unsafe {
        let methods: &IPrintOemUiVtbl = vtbl(object);
        let hr = (methods.device_property_sheets)(object, &mut info, 0);
        (methods.release)(object);
        hr
    };
    (hr, info.result)
}

#[test]
fn a_page_lives_from_init_to_destroy() {
    let _serial = serial();
    let mut cpsui = Cpsui::default();
    assert_eq!(init_device_page(&mut cpsui), (S_OK, 7));
    assert!(!can_unload(), "the page's callbacks point into the DLL");
    let (callback, id) = cpsui.callback.expect("the page callback was added");
    assert_eq!(callback, page_callback as *const () as isize);

    let call = |cpsui: &mut Cpsui, reason: u16, lparam: isize| {
        let mut info = property_info(cpsui, reason, id);
        // SAFETY: the structures of a CPSUI call.
        let ret = unsafe { page_callback(&mut info, lparam) };
        (ret, info.result)
    };
    assert_eq!(call(&mut cpsui, PROPSHEETUI_REASON_INIT, 0), (1, 7));
    let page = cpsui.page.as_ref().expect("the page was added");
    assert_eq!(page.dwSize as usize, size_of::<PROPSHEETPAGEW>());
    assert_eq!(page.lParam, id);
    // SAFETY: the union holds a template because of PSP_DLGINDIRECT.
    let template = unsafe { page.Anonymous1.pResource } as *const u32;
    assert!(page.dwFlags & PSP_DLGINDIRECT != 0 && template.is_aligned());

    let result = SetResultInfo {
        cb_size: size_of::<SetResultInfo>() as u16,
        w_reserved: 0,
        h_set_result: null_mut(),
        result: 5,
    };
    let lparam = (&raw const result) as isize;
    assert_eq!(
        call(&mut cpsui, PROPSHEETUI_REASON_SET_RESULT, lparam),
        (1, 5)
    );
    assert_eq!(call(&mut cpsui, PROPSHEETUI_REASON_DESTROY, 0), (1, 1));
    assert!(can_unload());
    // CPSUI may destroy a page more than once, and a page that is gone
    // cannot be added.
    assert_eq!(call(&mut cpsui, PROPSHEETUI_REASON_DESTROY, 0), (1, 1));
    assert_eq!(call(&mut cpsui, PROPSHEETUI_REASON_INIT, 0), (0, 0));
    // SAFETY: null is the case under test.
    assert_eq!(unsafe { page_callback(null_mut(), 0) }, 0);
}

#[test]
fn a_page_that_cpsui_refuses_leaves_nothing_behind() {
    let _serial = serial();
    let mut cpsui = Cpsui {
        refuse: true,
        ..Default::default()
    };
    assert_eq!(init_device_page(&mut cpsui), (E_FAIL, 0));
    assert!(can_unload());
}

/// The dialog of page `id`, as comctl32 creates it. The page is a child
/// window, so it gets the desktop as parent. The caller destroys it.
fn page_dialog(id: isize) -> HWND {
    // SAFETY: zero is valid, and the dialog procedure reads only lParam.
    let mut page: PROPSHEETPAGEW = unsafe { zeroed() };
    page.lParam = id;
    // SAFETY: a valid template and dialog procedure.
    let hwnd = unsafe {
        CreateDialogIndirectParamW(
            dll_instance(),
            dialog_template().as_ptr().cast::<DLGTEMPLATE>(),
            GetDesktopWindow(),
            Some(dialog_proc),
            (&raw const page) as isize,
        )
    };
    // SAFETY: no preconditions.
    assert!(!hwnd.is_null(), "error {}", unsafe { GetLastError() });
    hwnd
}

/// Press the sheet's OK button. True when the page lets the sheet close.
///
/// # Safety
/// `hwnd` must be a page dialog of this thread.
unsafe fn sheet_applies(hwnd: HWND) -> bool {
    let notify = NMHDR {
        hwndFrom: hwnd,
        idFrom: 0,
        code: PSN_APPLY,
    };
    // SAFETY: the NMHDR outlives the call.
    let result = unsafe {
        SendMessageW(hwnd, WM_NOTIFY, 0, (&raw const notify) as isize);
        GetWindowLongPtrW(hwnd, DWLP_MSGRESULT as i32)
    };
    assert!(result == 0 || result == PSNRET_INVALID as _, "{result}");
    result == 0
}

/// The button that answers the message boxes of this process, and how many
/// there were.
static ANSWER: AtomicU32 = AtomicU32::new(0);
static BOXES: AtomicU32 = AtomicU32::new(0);

/// `WH_CBT` hook that ends every message box with [`ANSWER`]. A page, or no
/// window at all, gets the activation back when a box is gone.
unsafe extern "system" fn answer_box(code: i32, wparam: WPARAM, lparam: LPARAM) -> isize {
    let window = wparam as HWND;
    // SAFETY: for HCBT_ACTIVATE, wParam is the window or null.
    let is_page = || unsafe { !GetPropW(window, PAGE_PROP).is_null() };
    if code == HCBT_ACTIVATE as i32 && !window.is_null() && !is_page() {
        BOXES.fetch_add(1, Ordering::SeqCst);
        // SAFETY: a message box is a modal dialog of this thread.
        unsafe { EndDialog(window, ANSWER.load(Ordering::SeqCst) as isize) };
    }
    // SAFETY: the arguments of this call.
    unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
}

/// Run `action`, which has to show `boxes` message boxes, and answer them
/// with `button`.
fn answering<T>(button: i32, boxes: u32, action: impl FnOnce() -> T) -> T {
    ANSWER.store(button as u32, Ordering::SeqCst);
    BOXES.store(0, Ordering::SeqCst);
    // SAFETY: a hook of this thread only, removed below.
    let hook =
        unsafe { SetWindowsHookExW(WH_CBT, Some(answer_box), null_mut(), GetCurrentThreadId()) };
    assert!(!hook.is_null());
    let result = action();
    // SAFETY: the hook set above.
    unsafe { UnhookWindowsHookEx(hook) };
    assert_eq!(BOXES.load(Ordering::SeqCst), boxes, "message boxes");
    result
}

#[test]
fn a_typed_value_is_stored_refused_or_asked_about_and_never_lost() {
    const PORT: &str = "RongtaUSB PORT:SN-1";
    let _serial = serial();
    let folder = std::env::temp_dir().join(format!("wrongta-page-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    // The page looks for the profile below APPDATA. No other test uses it.
    std::env::set_var("APPDATA", &folder);
    let stored = |id: &str| profile::load(&folder.join("Wrongta"), PORT, None).values[id].clone();
    let id = PAGES
        .register(PageState {
            target: PortTarget::Single(PORT.into()),
            connected: None,
            info_text: "info".into(),
            ids: Mutex::new(Vec::new()),
            shown: Mutex::new(Shown::default()),
        })
        .unwrap();
    let hwnd = page_dialog(id as isize);
    // SAFETY: messages to the page dialog, which is destroyed below.
    unsafe {
        let state = window_page(hwnd).unwrap();
        let select = |setting: &str| {
            let row = lock(&state.ids)
                .iter()
                .position(|id| *id == setting)
                .unwrap();
            SendDlgItemMessageW(hwnd, ID_LIST, LB_SETCURSEL, row, 0);
            let changed = ID_LIST as usize | (LBN_SELCHANGE as usize) << 16;
            SendMessageW(hwnd, WM_COMMAND, changed, 0);
        };
        let selected = || lock(&state.ids)[current_index(hwnd).unwrap()];
        let field = || typed_text(hwnd).unwrap();

        // Reading and closing the page stores nothing.
        answering(IDOK, 0, || select("serial_parity"));
        assert_eq!(field(), "None");
        assert!(answering(IDOK, 0, || sheet_applies(hwnd)));
        assert!(!folder.exists());

        // OK stores a value that was typed without pressing Set.
        set_text(hwnd, ID_VALUE, "even");
        assert!(answering(IDOK, 0, || sheet_applies(hwnd)));
        assert_eq!(
            (stored("serial_parity").as_str(), field().as_str()),
            ("2", "Even")
        );

        // A refused value keeps the sheet open, and the text.
        set_text(hwnd, ID_VALUE, "7");
        assert!(!answering(IDOK, 1, || sheet_applies(hwnd)));
        assert_eq!(
            (stored("serial_parity").as_str(), field().as_str()),
            ("2", "7")
        );

        // Another row: Yes returns to a value that is refused (the question
        // and then the reason).
        answering(IDYES, 2, || select("serial_baud"));
        assert_eq!((selected(), field().as_str()), ("serial_parity", "7"));
        // Yes stores a good one and goes on.
        set_text(hwnd, ID_VALUE, "Odd");
        answering(IDYES, 1, || select("serial_baud"));
        assert_eq!(
            (selected(), stored("serial_parity").as_str()),
            ("serial_baud", "1")
        );
        // No drops it.
        set_text(hwnd, ID_VALUE, "9600");
        let before = stored("serial_baud");
        answering(IDNO, 1, || select("serial_parity"));
        assert_eq!((selected(), field().as_str()), ("serial_parity", "Odd"));
        assert_eq!(stored("serial_baud"), before);

        // A secret and a setting the RP332 does not have cannot be typed.
        for setting in ["wifi_key", "wifi_ssid"] {
            answering(IDOK, 0, || select(setting));
            assert_eq!(IsWindowEnabled(GetDlgItem(hwnd, ID_VALUE)), 0, "{setting}");
            assert_eq!(IsWindowEnabled(GetDlgItem(hwnd, ID_SET)), 0, "{setting}");
        }
        assert_ne!(DestroyWindow(hwnd), 0);
    }
    assert!(PAGES.unregister(id));
    assert!(can_unload());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_page_without_a_port_shows_no_settings_and_applies() {
    let _serial = serial();
    let mut cpsui = Cpsui::default();
    assert_eq!(init_device_page(&mut cpsui), (S_OK, 7));
    let (_, id) = cpsui.callback.unwrap();
    let hwnd = page_dialog(id);
    // SAFETY: messages to the page dialog, which is destroyed below.
    unsafe {
        assert!(window_page(hwnd).is_some());
        let mut text = [0u16; 512];
        let len = GetDlgItemTextW(hwnd, ID_INFO, text.as_mut_ptr(), text.len() as i32);
        let text = String::from_utf16_lossy(&text[..len as usize]);
        assert!(
            text.contains(r"\\server\Receipt is shared by another computer"),
            "{text}"
        );
        assert_eq!(SendDlgItemMessageW(hwnd, ID_LIST, LB_GETCOUNT, 0, 0), 0);
        for (control, enabled) in [
            (ID_LIST, false),
            (ID_VALUE, false),
            (ID_SET, false),
            (ID_RELOAD, false),
            (ID_OPEN, true),
        ] {
            let window = GetDlgItem(hwnd, control);
            assert!(!window.is_null(), "{control}");
            assert_eq!(IsWindowEnabled(window) != 0, enabled, "{control}");
        }

        // Nothing was typed, so the sheet may close.
        assert!(sheet_applies(hwnd));
        assert_ne!(DestroyWindow(hwnd), 0);
    }
    assert!(PAGES.unregister(id as u32));
    assert!(can_unload());
}
