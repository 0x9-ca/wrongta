//! The queue stores the cash drawer and panel button settings as printer
//! properties.
//!
//! Unidrv keeps these two GPD features (PRINTER_PROPERTY) outside the print
//! ticket. Windows' own route reads and writes them: the PrintManagement
//! provider's `MSFT_PrinterProperty` class in `root\StandardCimv2`, the class
//! behind `Get-PrinterProperty` and `Set-PrinterProperty`. A property change
//! rewrites both `PrinterDriverData\FeatureKeyword` and `PrinterData`, so
//! this module never writes directly to the registry.
//! Writing requires elevation and the Manage Printers right on the queue.
//! Each change applies to every user.
//!
//! Reading: an `ExecQuery` of the class with a `PrinterName` context value,
//! as Get-PrinterProperty's `PrinterName` query option does. Writing: the
//! static method `SetByPrinterName(PrinterName, PropertyName, Value)`, then a
//! read back. Values are the GPD option names `V0` (off) and `V1` (on) only.

use rongta_settings::{queue_defs, QueueStore, SettingDef};

/// Prefix of a GPD feature in `MSFT_PrinterProperty.PropertyName`.
pub const PROPERTY_PREFIX: &str = "Config:";

/// The only values written or accepted: the GPD option names.
pub const VALUES: [&str; 2] = ["V0", "V1"];

/// Most rows read from one query (the queue has two such properties).
const MAX_ROWS: usize = 256;

/// The printer-property settings (`drawer_kick`, `panel_buttons`).
pub fn defs() -> impl Iterator<Item = &'static SettingDef> {
    queue_defs().filter(|d| d.queue_store() == Some(QueueStore::PrinterProperty))
}

/// Whether `id` is a printer-property setting.
pub fn is_printer_property(id: &str) -> bool {
    defs().any(|d| d.id == id)
}

/// The `MSFT_PrinterProperty.PropertyName` of setting `id`.
pub fn property_name(id: &str) -> Option<String> {
    defs()
        .find(|d| d.id == id)
        .and_then(SettingDef::queue_feature)
        .map(|f| format!("{PROPERTY_PREFIX}{f}"))
}

/// The setting whose property is `name` (exact match).
pub fn setting_of_property(name: &str) -> Option<&'static SettingDef> {
    let feature = name.strip_prefix(PROPERTY_PREFIX)?;
    defs().find(|d| d.queue_feature() == Some(feature))
}

/// Display text of a value.
pub fn value_label(value: &str) -> &'static str {
    match value {
        "V0" => "Off",
        "V1" => "On",
        _ => "(unknown)",
    }
}

/// One change to write: setting id, property name, value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyChange {
    pub id: &'static str,
    pub property: String,
    pub value: &'static str,
}

/// Check `wanted` (setting id, value): printer-property settings only,
/// values `V0`/`V1` only, each setting once.
pub fn plan_changes(wanted: &[(&str, &str)]) -> Result<Vec<PropertyChange>, String> {
    let mut out: Vec<PropertyChange> = Vec::new();
    for (id, value) in wanted {
        let def = defs()
            .find(|d| d.id == *id)
            .ok_or_else(|| format!("{id} is not a printer property"))?;
        let property =
            property_name(def.id).ok_or_else(|| format!("{id} has no property name"))?;
        let value = VALUES
            .iter()
            .copied()
            .find(|v| v == value)
            .ok_or_else(|| format!("{id}: value {value} is not V0 or V1"))?;
        if out.iter().any(|c| c.id == def.id) {
            return Err(format!("{id} is set twice"));
        }
        out.push(PropertyChange {
            id: def.id,
            property,
            value,
        });
    }
    Ok(out)
}

/// The printer-property settings among the rows of a query for `queue`:
/// (PrinterName, PropertyName, Value). Rows of other properties are left
/// out. A row for another queue, a second row for a setting or a value
/// other than V0/V1 is an error: it would mean the queue does not carry
/// wrongta's driver or the answer is not the one asked for.
pub fn parse_rows(
    queue: &str,
    rows: &[(String, String, String)],
) -> Result<Vec<(&'static str, String)>, String> {
    if rows.len() > MAX_ROWS {
        return Err(format!("too many printer properties ({})", rows.len()));
    }
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for (printer, property, value) in rows {
        if printer != queue {
            return Err("the printer properties of another queue were returned".into());
        }
        let Some(def) = setting_of_property(property) else {
            continue;
        };
        if !VALUES.contains(&value.as_str()) {
            return Err(format!("{} has the unexpected value {:?}", def.id, value.chars().take(32).collect::<String>()));
        }
        if out.iter().any(|(id, _)| *id == def.id) {
            return Err(format!("{} appears twice", def.id));
        }
        out.push((def.id, value.clone()));
    }
    Ok(out)
}

/// The printer properties of one queue: (setting id, value), in [`defs`]
/// order, only those the queue has.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PrinterProps {
    pub values: Vec<(&'static str, String)>,
}

impl PrinterProps {
    pub fn value(&self, id: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, v)| v.as_str())
    }
}

/// What one `SetByPrinterName` call said about itself.
///
/// The method is declared `uint32 SetByPrinterName(PrinterName,
/// PropertyName, Value, ComputerName)` with no out parameters (Get-CimClass
/// on Windows 11 26H2), and the PrintManagement CDXML marks its return value
/// `<ErrorCode />`. `ExecMethod` has returned `S_OK` with no
/// output object for a change that took effect. A missing output object
/// or `ReturnValue` does not indicate failure. Reading the property back
/// determines whether the change took effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetStatus {
    /// ReturnValue 0.
    Ok,
    /// No output object or no integer ReturnValue: the read back decides.
    NotReported,
}

/// Judge one set from its output: `None` = no output object,
/// `Some(None)` = an output object without an integer ReturnValue,
/// `Some(Some(code))` = ReturnValue `code`. A non-zero code is a failure.
pub fn judge_set(property: &str, output: Option<Option<u32>>) -> Result<SetStatus, String> {
    match output {
        None | Some(None) => Ok(SetStatus::NotReported),
        Some(Some(0)) => Ok(SetStatus::Ok),
        Some(Some(code)) => {
            let hint = if code == 5 {
                " (access denied: run elevated, it needs the Manage Printers right)"
            } else {
                ""
            };
            Err(format!("setting {property} failed (error {code}){hint}"))
        }
    }
}

/// Result of [`write`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropsReport {
    /// Settings that did not take: (id, wanted, found after the write).
    pub not_taken: Vec<(String, String, String)>,
    /// Printer properties not asked for whose value changed: (id, before,
    /// after).
    pub also_changed: Vec<(String, String, String)>,
    pub after: PrinterProps,
}

/// Build the report of a write from the values before and after it.
pub fn report(wanted: &[PropertyChange], before: &PrinterProps, after: PrinterProps) -> PropsReport {
    let asked: Vec<(&str, &str)> = wanted.iter().map(|c| (c.id, c.value)).collect();
    PropsReport {
        not_taken: crate::queue::not_taken(&asked, &after.values),
        also_changed: crate::queue::changed_besides(&before.values, &after.values, &asked),
        after,
    }
}

/// A queue name that can be passed to Windows: not empty, no control
/// characters, at most 220 characters (MAX_PATH less the server part).
pub fn check_queue_name(queue: &str) -> Result<(), String> {
    if queue.is_empty() || queue.chars().count() > 220 || queue.chars().any(char::is_control) {
        return Err("not a valid print queue name".into());
    }
    Ok(())
}

#[cfg(windows)]
pub use win::{read, write};

/// Printer properties need Windows.
#[cfg(not(windows))]
pub fn read(_queue: &str) -> Result<PrinterProps, String> {
    Err("the queue's printer properties exist only on Windows".into())
}

/// Printer properties need Windows.
#[cfg(not(windows))]
pub fn write(_queue: &str, _wanted: &[(&str, &str)]) -> Result<PropsReport, String> {
    Err("the queue's printer properties exist only on Windows".into())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    use super::{
        check_queue_name, defs, judge_set, parse_rows, plan_changes, report, PrinterProps, PropsReport, SetStatus,
        MAX_ROWS,
    };

    type Hresult = i32;
    type Bstr = *mut u16;
    type Unknown = *mut c_void;

    #[repr(C)]
    #[allow(dead_code)]
    struct Guid(u32, u16, u16, [u8; 8]);

    /// CLSID_WbemLocator, IID_IWbemLocator, CLSID_WbemContext,
    /// IID_IWbemContext (wbemcli.h).
    const CLSID_WBEM_LOCATOR: Guid = Guid(0x4590_F811, 0x1D3A, 0x11D0, [0x89, 0x1F, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);
    const IID_WBEM_LOCATOR: Guid = Guid(0xDC12_A687, 0x737F, 0x11CF, [0x88, 0x4D, 0x00, 0xAA, 0x00, 0x4B, 0x2E, 0x24]);
    const CLSID_WBEM_CONTEXT: Guid = Guid(0x674B_6698, 0xEE92, 0x11D0, [0xAD, 0x71, 0x00, 0xC0, 0x4F, 0xD8, 0xFD, 0xFF]);
    const IID_WBEM_CONTEXT: Guid = Guid(0x44AC_A674, 0xE8FC, 0x11D0, [0xA0, 0x7C, 0x00, 0xC0, 0x4F, 0xB6, 0x88, 0x20]);

    const CLSCTX_INPROC_SERVER: u32 = 1;
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const RPC_E_CHANGED_MODE: Hresult = 0x8001_0106_u32 as i32;
    const RPC_C_AUTHN_WINNT: u32 = 10;
    const RPC_C_AUTHZ_NONE: u32 = 0;
    const RPC_C_AUTHN_LEVEL_CALL: u32 = 3;
    const RPC_C_IMP_LEVEL_IMPERSONATE: u32 = 3;
    const EOAC_NONE: u32 = 0;
    const WBEM_FLAG_CONNECT_USE_MAX_WAIT: i32 = 0x80;
    const WBEM_FLAG_RETURN_IMMEDIATELY: i32 = 0x10;
    const WBEM_FLAG_FORWARD_ONLY: i32 = 0x20;
    const WBEM_S_TIMEDOUT: Hresult = 0x0004_0004;
    /// Wait for each row at most this long (ms).
    const ROW_TIMEOUT_MS: i32 = 30_000;
    const VT_EMPTY: u16 = 0;
    const VT_NULL: u16 = 1;
    const VT_I4: u16 = 3;
    const VT_BSTR: u16 = 8;
    const VT_UI4: u16 = 19;
    /// Longest string read from a VARIANT (UTF-16 units).
    const MAX_STRING_UNITS: u32 = 1024;

    const NAMESPACE: &str = "ROOT\\StandardCimv2";
    const CLASS: &str = "MSFT_PrinterProperty";
    const METHOD: &str = "SetByPrinterName";
    const QUERY: &str = "SELECT * FROM MSFT_PrinterProperty";

    /// VARIANT (oaidl.h): 16 bytes on x86, 24 on 64-bit targets.
    #[repr(C, align(8))]
    struct Variant {
        vt: u16,
        #[allow(dead_code)]
        reserved: [u16; 3],
        data: [usize; 2],
    }

    impl Variant {
        fn empty() -> Self {
            Variant {
                vt: VT_EMPTY,
                reserved: [0; 3],
                data: [0; 2],
            }
        }
    }

    type CoInitializeEx = unsafe extern "system" fn(*const c_void, u32) -> Hresult;
    type CoUninitialize = unsafe extern "system" fn();
    type CoCreateInstance =
        unsafe extern "system" fn(*const Guid, Unknown, u32, *const Guid, *mut Unknown) -> Hresult;
    type CoSetProxyBlanket = unsafe extern "system" fn(
        Unknown,
        u32,
        u32,
        *const u16,
        u32,
        u32,
        *const c_void,
        u32,
    ) -> Hresult;
    type SysAllocStringLen = unsafe extern "system" fn(*const u16, u32) -> Bstr;
    type SysFreeString = unsafe extern "system" fn(Bstr);
    type SysStringLen = unsafe extern "system" fn(Bstr) -> u32;
    type VariantClear = unsafe extern "system" fn(*mut Variant) -> Hresult;

    struct Api {
        co_init: CoInitializeEx,
        co_uninit: CoUninitialize,
        create: CoCreateInstance,
        blanket: CoSetProxyBlanket,
        alloc: SysAllocStringLen,
        free: SysFreeString,
        len: SysStringLen,
        clear: VariantClear,
    }

    fn load(dll: &str) -> Option<*mut c_void> {
        let name: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name, System32 only. Never freed, so the
        // function pointers stay valid for the life of the process.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!module.is_null()).then_some(module)
    }

    fn api() -> Result<&'static Api, String> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            let ole = load("ole32.dll")?;
            let oleaut = load("oleaut32.dll")?;
            type Export = unsafe extern "system" fn() -> isize;
            // SAFETY: valid modules, NUL-terminated export names.
            let get = |m: *mut c_void, name: &std::ffi::CStr| unsafe {
                GetProcAddress(m, name.as_ptr().cast())
            };
            let f: [Export; 8] = [
                get(ole, c"CoInitializeEx")?,
                get(ole, c"CoUninitialize")?,
                get(ole, c"CoCreateInstance")?,
                get(ole, c"CoSetProxyBlanket")?,
                get(oleaut, c"SysAllocStringLen")?,
                get(oleaut, c"SysFreeString")?,
                get(oleaut, c"SysStringLen")?,
                get(oleaut, c"VariantClear")?,
            ];
            // SAFETY: the exports have exactly these signatures (objbase.h,
            // oleauto.h), system calling convention.
            Some(unsafe {
                use std::mem::transmute as t;
                Api {
                    co_init: t::<Export, CoInitializeEx>(f[0]),
                    co_uninit: t::<Export, CoUninitialize>(f[1]),
                    create: t::<Export, CoCreateInstance>(f[2]),
                    blanket: t::<Export, CoSetProxyBlanket>(f[3]),
                    alloc: t::<Export, SysAllocStringLen>(f[4]),
                    free: t::<Export, SysFreeString>(f[5]),
                    len: t::<Export, SysStringLen>(f[6]),
                    clear: t::<Export, VariantClear>(f[7]),
                }
            })
        })
        .as_ref()
        .ok_or_else(|| "the Windows COM libraries (ole32, oleaut32) are not available".to_string())
    }

    fn hr_error(what: &str, hr: Hresult) -> String {
        let hint = match hr as u32 {
            0x8004_1003 | 0x8007_0005 => ": access denied (run elevated: it needs the Manage Printers right)",
            0x8004_1002 => ": not found",
            _ => "",
        };
        format!("{what} failed (0x{:08X}){hint}", hr as u32)
    }

    /// COM for the calling thread, undone on drop when this call did it.
    struct Com(&'static Api, bool);

    impl Com {
        fn init(api: &'static Api) -> Result<Self, String> {
            // SAFETY: no preconditions; reserved pointer is null.
            let hr = unsafe { (api.co_init)(null(), COINIT_APARTMENTTHREADED) };
            if hr >= 0 {
                Ok(Com(api, true))
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Com(api, false))
            } else {
                Err(hr_error("CoInitializeEx", hr))
            }
        }
    }

    impl Drop for Com {
        fn drop(&mut self) {
            if self.1 {
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { (self.0.co_uninit)() };
            }
        }
    }

    /// A BSTR owned by this side, freed on drop.
    struct BStr(&'static Api, Bstr);

    impl BStr {
        fn new(api: &'static Api, text: &str) -> Result<Self, String> {
            let units: Vec<u16> = text.encode_utf16().collect();
            let len = u32::try_from(units.len()).map_err(|_| "string too long".to_string())?;
            // SAFETY: `units` holds `len` units.
            let b = unsafe { (api.alloc)(units.as_ptr(), len) };
            if b.is_null() {
                return Err("out of memory".into());
            }
            Ok(BStr(api, b))
        }

        /// Hand the BSTR over (to a VARIANT that frees it).
        fn into_raw(self) -> Bstr {
            let b = self.1;
            std::mem::forget(self);
            b
        }
    }

    impl Drop for BStr {
        fn drop(&mut self) {
            // SAFETY: allocated by SysAllocStringLen, freed once.
            unsafe { (self.0.free)(self.1) };
        }
    }

    /// A NUL-terminated wide string for LPCWSTR parameters.
    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// The `index`-th vtable entry of COM object `this`.
    ///
    /// SAFETY: `this` is a live COM interface pointer whose vtable has a
    /// function of type `F` at `index`.
    unsafe fn slot<F: Copy>(this: Unknown, index: usize) -> F {
        unsafe {
            let vtbl = *(this as *const *const usize);
            std::mem::transmute_copy::<usize, F>(&*vtbl.add(index))
        }
    }

    /// An interface pointer, released on drop.
    struct Obj(Unknown);

    impl Obj {
        fn new(ptr: Unknown, what: &str) -> Result<Self, String> {
            if ptr.is_null() {
                Err(format!("{what} returned no object"))
            } else {
                Ok(Obj(ptr))
            }
        }
    }

    impl Drop for Obj {
        fn drop(&mut self) {
            type Release = unsafe extern "system" fn(Unknown) -> u32;
            // SAFETY: IUnknown::Release is entry 2 of every vtable.
            unsafe { slot::<Release>(self.0, 2)(self.0) };
        }
    }

    /// A VARIANT read from WMI, cleared on drop.
    struct Value(&'static Api, Variant);

    impl Drop for Value {
        fn drop(&mut self) {
            // SAFETY: a VARIANT filled by the callee or empty.
            unsafe { (self.0.clear)(&mut self.1) };
        }
    }

    impl Value {
        fn string(&self) -> Option<String> {
            if self.1.vt != VT_BSTR {
                return None;
            }
            let b = self.1.data[0] as Bstr;
            if b.is_null() {
                return Some(String::new());
            }
            // SAFETY: a BSTR of the VARIANT, at most its own length read.
            let n = unsafe { (self.0.len)(b) }.min(MAX_STRING_UNITS) as usize;
            // SAFETY: `n` units are inside the BSTR.
            let units = unsafe { std::slice::from_raw_parts(b, n) };
            Some(String::from_utf16_lossy(units))
        }

        fn u32(&self) -> Option<u32> {
            match self.1.vt {
                VT_I4 | VT_UI4 => Some((self.1.data[0] as u64 & 0xFFFF_FFFF) as u32),
                _ => None,
            }
        }
    }

    // wbemcli.h vtable entries.
    type ConnectServer = unsafe extern "system" fn(
        Unknown,
        Bstr,
        Bstr,
        Bstr,
        Bstr,
        i32,
        Bstr,
        Unknown,
        *mut Unknown,
    ) -> Hresult;
    type GetObject =
        unsafe extern "system" fn(Unknown, Bstr, i32, Unknown, *mut Unknown, *mut Unknown) -> Hresult;
    type ExecQuery =
        unsafe extern "system" fn(Unknown, Bstr, Bstr, i32, Unknown, *mut Unknown) -> Hresult;
    type ExecMethod = unsafe extern "system" fn(
        Unknown,
        Bstr,
        Bstr,
        i32,
        Unknown,
        Unknown,
        *mut Unknown,
        *mut Unknown,
    ) -> Hresult;
    type EnumNext = unsafe extern "system" fn(Unknown, i32, u32, *mut Unknown, *mut u32) -> Hresult;
    type ObjGet =
        unsafe extern "system" fn(Unknown, *const u16, i32, *mut Variant, *mut i32, *mut i32) -> Hresult;
    type ObjPut = unsafe extern "system" fn(Unknown, *const u16, i32, *mut Variant, i32) -> Hresult;
    type SpawnInstance = unsafe extern "system" fn(Unknown, i32, *mut Unknown) -> Hresult;
    type GetMethod =
        unsafe extern "system" fn(Unknown, *const u16, i32, *mut Unknown, *mut Unknown) -> Hresult;
    type ContextSetValue = unsafe extern "system" fn(Unknown, *const u16, i32, *mut Variant) -> Hresult;

    const LOCATOR_CONNECT_SERVER: usize = 3;
    const SERVICES_GET_OBJECT: usize = 6;
    const SERVICES_EXEC_QUERY: usize = 20;
    const SERVICES_EXEC_METHOD: usize = 24;
    const ENUM_NEXT: usize = 4;
    const OBJECT_GET: usize = 4;
    const OBJECT_PUT: usize = 5;
    const OBJECT_SPAWN_INSTANCE: usize = 15;
    const OBJECT_GET_METHOD: usize = 19;
    const CONTEXT_SET_VALUE: usize = 8;

    fn get(api: &'static Api, obj: &Obj, name: &str) -> Result<Value, String> {
        let name_w = wide(name);
        let mut v = Value(api, Variant::empty());
        // SAFETY: live IWbemClassObject, NUL-terminated name, out VARIANT.
        let hr = unsafe {
            slot::<ObjGet>(obj.0, OBJECT_GET)(obj.0, name_w.as_ptr(), 0, &mut v.1, null_mut(), null_mut())
        };
        if hr < 0 {
            return Err(hr_error(&format!("reading {name}"), hr));
        }
        Ok(v)
    }

    fn put_string(api: &'static Api, obj: &Obj, name: &str, text: &str) -> Result<(), String> {
        let name_w = wide(name);
        let mut v = Value(api, Variant::empty());
        v.1.vt = VT_BSTR;
        v.1.data[0] = BStr::new(api, text)?.into_raw() as usize;
        // SAFETY: live IWbemClassObject; Put copies the VARIANT, which is
        // cleared (its BSTR freed) when `v` drops.
        let hr = unsafe { slot::<ObjPut>(obj.0, OBJECT_PUT)(obj.0, name_w.as_ptr(), 0, &mut v.1, 0) };
        if hr < 0 {
            return Err(hr_error(&format!("setting {name}"), hr));
        }
        Ok(())
    }

    /// Set the proxy security so WMI may impersonate this user.
    fn secure(api: &Api, obj: &Obj) -> Result<(), String> {
        // SAFETY: live proxy; null principal and identity = the defaults.
        let hr = unsafe {
            (api.blanket)(
                obj.0,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                null(),
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                null(),
                EOAC_NONE,
            )
        };
        if hr < 0 {
            return Err(hr_error("CoSetProxyBlanket", hr));
        }
        Ok(())
    }

    /// A connection to `root\StandardCimv2`.
    struct Wmi {
        api: &'static Api,
        services: Obj,
        _com: Com,
    }

    impl Wmi {
        fn connect() -> Result<Self, String> {
            let api = api()?;
            let com = Com::init(api)?;
            let mut p: Unknown = null_mut();
            // SAFETY: GUIDs from wbemcli.h, out pointer.
            let hr = unsafe {
                (api.create)(&CLSID_WBEM_LOCATOR, null_mut(), CLSCTX_INPROC_SERVER, &IID_WBEM_LOCATOR, &mut p)
            };
            if hr < 0 {
                return Err(hr_error("creating the WMI locator", hr));
            }
            let locator = Obj::new(p, "the WMI locator")?;
            let ns = BStr::new(api, NAMESPACE)?;
            let mut s: Unknown = null_mut();
            // SAFETY: live IWbemLocator; null user, password, locale and
            // authority = the current user on this computer.
            let hr = unsafe {
                slot::<ConnectServer>(locator.0, LOCATOR_CONNECT_SERVER)(
                    locator.0,
                    ns.1,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    WBEM_FLAG_CONNECT_USE_MAX_WAIT,
                    null_mut(),
                    null_mut(),
                    &mut s,
                )
            };
            if hr < 0 {
                return Err(hr_error("connecting to WMI root\\StandardCimv2", hr));
            }
            let services = Obj::new(s, "ConnectServer")?;
            secure(api, &services)?;
            Ok(Wmi {
                api,
                services,
                _com: com,
            })
        }

        /// (PrinterName, PropertyName, Value) of every row the provider
        /// returns for `queue`.
        fn rows(&self, queue: &str) -> Result<Vec<(String, String, String)>, String> {
            let api = self.api;
            let mut c: Unknown = null_mut();
            // SAFETY: GUIDs from wbemcli.h, out pointer.
            let hr = unsafe {
                (api.create)(&CLSID_WBEM_CONTEXT, null_mut(), CLSCTX_INPROC_SERVER, &IID_WBEM_CONTEXT, &mut c)
            };
            if hr < 0 {
                return Err(hr_error("creating a WMI context", hr));
            }
            let context = Obj::new(c, "the WMI context")?;
            {
                let key = wide("PrinterName");
                let mut v = Value(api, Variant::empty());
                v.1.vt = VT_BSTR;
                v.1.data[0] = BStr::new(api, queue)?.into_raw() as usize;
                // SAFETY: live IWbemContext; SetValue copies the VARIANT.
                let hr = unsafe {
                    slot::<ContextSetValue>(context.0, CONTEXT_SET_VALUE)(context.0, key.as_ptr(), 0, &mut v.1)
                };
                if hr < 0 {
                    return Err(hr_error("setting the PrinterName context", hr));
                }
            }
            let lang = BStr::new(api, "WQL")?;
            let query = BStr::new(api, QUERY)?;
            let mut e: Unknown = null_mut();
            // SAFETY: live IWbemServices, live context, out pointer.
            let hr = unsafe {
                slot::<ExecQuery>(self.services.0, SERVICES_EXEC_QUERY)(
                    self.services.0,
                    lang.1,
                    query.1,
                    WBEM_FLAG_RETURN_IMMEDIATELY | WBEM_FLAG_FORWARD_ONLY,
                    context.0,
                    &mut e,
                )
            };
            if hr < 0 {
                return Err(hr_error("querying the printer properties", hr));
            }
            let rows_enum = Obj::new(e, "ExecQuery")?;
            // The enumerator is a proxy too. Local enumerators may refuse
            // the call (no proxy): that is not an error.
            let _ = secure(api, &rows_enum);
            let mut rows = Vec::new();
            loop {
                let mut o: Unknown = null_mut();
                let mut got: u32 = 0;
                // SAFETY: live IEnumWbemClassObject, room for one object.
                let hr = unsafe {
                    slot::<EnumNext>(rows_enum.0, ENUM_NEXT)(rows_enum.0, ROW_TIMEOUT_MS, 1, &mut o, &mut got)
                };
                if hr == WBEM_S_TIMEDOUT {
                    return Err("the printer properties did not arrive in time".into());
                }
                if hr < 0 {
                    return Err(hr_error("reading the printer properties", hr));
                }
                if got == 0 || o.is_null() {
                    // WBEM_S_FALSE: no more rows.
                    break;
                }
                let row = Obj::new(o, "a printer property row")?;
                if rows.len() >= MAX_ROWS {
                    return Err("too many printer properties".into());
                }
                let text = |name: &str| -> Result<String, String> {
                    let v = get(api, &row, name)?;
                    match v.1.vt {
                        VT_NULL | VT_EMPTY => Ok(String::new()),
                        _ => v.string().ok_or_else(|| format!("{name} is not a string")),
                    }
                };
                rows.push((text("PrinterName")?, text("PropertyName")?, text("Value")?));
            }
            Ok(rows)
        }

        fn set(&self, queue: &str, property: &str, value: &str) -> Result<SetStatus, String> {
            let api = self.api;
            let class_name = BStr::new(api, CLASS)?;
            let mut c: Unknown = null_mut();
            // SAFETY: live IWbemServices, out pointer, no call result.
            let hr = unsafe {
                slot::<GetObject>(self.services.0, SERVICES_GET_OBJECT)(
                    self.services.0,
                    class_name.1,
                    0,
                    null_mut(),
                    &mut c,
                    null_mut(),
                )
            };
            if hr < 0 {
                return Err(hr_error("opening MSFT_PrinterProperty", hr));
            }
            let class = Obj::new(c, "GetObject")?;
            let method_w = wide(METHOD);
            let mut sig: Unknown = null_mut();
            // SAFETY: live class object, out pointer for the in-signature.
            let hr = unsafe {
                slot::<GetMethod>(class.0, OBJECT_GET_METHOD)(class.0, method_w.as_ptr(), 0, &mut sig, null_mut())
            };
            if hr < 0 {
                return Err(hr_error("finding SetByPrinterName", hr));
            }
            let sig = Obj::new(sig, "GetMethod")?;
            let mut i: Unknown = null_mut();
            // SAFETY: live in-signature object, out pointer.
            let hr = unsafe { slot::<SpawnInstance>(sig.0, OBJECT_SPAWN_INSTANCE)(sig.0, 0, &mut i) };
            if hr < 0 {
                return Err(hr_error("preparing SetByPrinterName", hr));
            }
            let input = Obj::new(i, "SpawnInstance")?;
            put_string(api, &input, "PrinterName", queue)?;
            put_string(api, &input, "PropertyName", property)?;
            put_string(api, &input, "Value", value)?;
            let method = BStr::new(api, METHOD)?;
            let mut o: Unknown = null_mut();
            // SAFETY: live IWbemServices and input object, out pointer.
            let hr = unsafe {
                slot::<ExecMethod>(self.services.0, SERVICES_EXEC_METHOD)(
                    self.services.0,
                    class_name.1,
                    method.1,
                    0,
                    null_mut(),
                    input.0,
                    &mut o,
                    null_mut(),
                )
            };
            if hr < 0 {
                return Err(hr_error(&format!("setting {property}"), hr));
            }
            // A failed HRESULT ends the write. The provider can return S_OK
            // without an output object, so write() reads the property back
            // to verify the change.
            let output = if o.is_null() {
                None
            } else {
                let output = Obj::new(o, "SetByPrinterName")?;
                Some(get(api, &output, "ReturnValue").ok().and_then(|v| v.u32()))
            };
            judge_set(property, output)
        }

        fn props(&self, queue: &str) -> Result<PrinterProps, String> {
            let found = parse_rows(queue, &self.rows(queue)?)?;
            // In defs() order.
            let values = defs()
                .filter_map(|d| found.iter().find(|(id, _)| *id == d.id).cloned())
                .collect();
            Ok(PrinterProps { values })
        }
    }

    /// The cash drawer and panel buttons of `queue`.
    pub fn read(queue: &str) -> Result<PrinterProps, String> {
        check_queue_name(queue)?;
        Wmi::connect()?.props(queue)
    }

    /// Set `wanted` (setting id, V0 or V1) on `queue` for every user, then
    /// read them back. Needs the Manage Printers right.
    pub fn write(queue: &str, wanted: &[(&str, &str)]) -> Result<PropsReport, String> {
        check_queue_name(queue)?;
        let changes = plan_changes(wanted)?;
        if changes.is_empty() {
            return Err("nothing to change".into());
        }
        let wmi = Wmi::connect()?;
        let before = wmi.props(queue)?;
        for c in &changes {
            if before.value(c.id).is_none() {
                return Err(format!("the queue does not offer {}", c.id));
            }
        }
        let mut done: Vec<&str> = Vec::new();
        for c in &changes {
            if let Err(e) = wmi.set(queue, &c.property, c.value) {
                return Err(if done.is_empty() {
                    e
                } else {
                    format!("{e} (already changed: {})", done.join(", "))
                });
            }
            done.push(c.id);
        }
        // The provider can report success without an output object, so this
        // must not claim that the values were written.
        let after = wmi.props(queue).map_err(|e| {
            crate::queue::read_back_error(
                &format!("Windows reported no error for {}", done.join(", ")),
                &e,
            )
        })?;
        Ok(report(&changes, &before, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(p: &str, n: &str, v: &str) -> (String, String, String) {
        (p.to_string(), n.to_string(), v.to_string())
    }

    #[test]
    fn exactly_the_drawer_and_panel_settings() {
        let ids: Vec<&str> = defs().map(|d| d.id).collect();
        assert_eq!(ids, vec!["drawer_kick", "panel_buttons"]);
        assert_eq!(property_name("drawer_kick").as_deref(), Some("Config:CashDrawer"));
        assert_eq!(property_name("panel_buttons").as_deref(), Some("Config:PanelButtons"));
        assert_eq!(property_name("buzzer"), None);
        assert_eq!(setting_of_property("Config:CashDrawer").map(|d| d.id), Some("drawer_kick"));
        assert_eq!(setting_of_property("Config:PanelButtons").map(|d| d.id), Some("panel_buttons"));
        for bad in ["CashDrawer", "config:CashDrawer", "Config:Buzzer", "Config:CashDrawer ", ""] {
            assert!(setting_of_property(bad).is_none(), "{bad}");
        }
        assert!(is_printer_property("drawer_kick"));
        assert!(!is_printer_property("cut_mode"));
    }

    #[test]
    fn only_v0_and_v1_once_each() {
        assert_eq!(
            plan_changes(&[("drawer_kick", "V1"), ("panel_buttons", "V0")]).unwrap(),
            vec![
                PropertyChange { id: "drawer_kick", property: "Config:CashDrawer".into(), value: "V1" },
                PropertyChange { id: "panel_buttons", property: "Config:PanelButtons".into(), value: "V0" },
            ]
        );
        for bad in [
            ("drawer_kick", "V2"),
            ("drawer_kick", "v1"),
            ("drawer_kick", "1"),
            ("drawer_kick", ""),
            ("drawer_kick", "V1\0"),
            ("buzzer", "V1"),
            ("density", "V1"),
            ("no_such", "V0"),
        ] {
            assert!(plan_changes(&[bad]).is_err(), "{bad:?}");
        }
        assert!(plan_changes(&[("drawer_kick", "V0"), ("drawer_kick", "V1")]).is_err());
    }

    #[test]
    fn rows_of_the_usb001_queue_are_read() {
        // These rows reflect a query of the USB001 queue through IWbemServices
        // with the PrinterName context (System.Management).
        let q = "Rongta 80Series2 (ID-gd100000000000001)";
        let rows = vec![
            row(q, "Config:CashDrawer", "V0"),
            row(q, "Config:PanelButtons", "V1"),
            row(q, "Config:Other", "anything"),
        ];
        assert_eq!(
            parse_rows(q, &rows).unwrap(),
            vec![("drawer_kick", "V0".to_string()), ("panel_buttons", "V1".to_string())]
        );
        assert_eq!(parse_rows(q, &[]).unwrap(), vec![]);
    }

    #[test]
    fn wrong_answers_are_refused() {
        let q = "Q";
        assert!(parse_rows(q, &[row("Other", "Config:CashDrawer", "V0")]).is_err());
        assert!(parse_rows(q, &[row("q", "Config:CashDrawer", "V0")]).is_err());
        assert!(parse_rows(q, &[row(q, "Config:CashDrawer", "V7")]).is_err());
        assert!(parse_rows(q, &[row(q, "Config:CashDrawer", "")]).is_err());
        assert!(parse_rows(
            q,
            &[row(q, "Config:CashDrawer", "V0"), row(q, "Config:CashDrawer", "V1")]
        )
        .is_err());
        let many: Vec<_> = (0..=MAX_ROWS).map(|i| row(q, &format!("Config:X{i}"), "V0")).collect();
        assert!(parse_rows(q, &many).is_err());
    }

    #[test]
    fn read_back_is_compared() {
        let changes = plan_changes(&[("drawer_kick", "V1")]).unwrap();
        let before = PrinterProps {
            values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
        };
        let ok = report(
            &changes,
            &before,
            PrinterProps { values: vec![("drawer_kick", "V1".into()), ("panel_buttons", "V1".into())] },
        );
        assert!(ok.not_taken.is_empty());
        assert!(ok.also_changed.is_empty());
        let bad = report(
            &changes,
            &before,
            PrinterProps { values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V0".into())] },
        );
        assert_eq!(bad.not_taken, vec![("drawer_kick".into(), "V1".into(), "V0".into())]);
        assert_eq!(bad.also_changed, vec![("panel_buttons".into(), "V1".into(), "V0".into())]);
        let gone = report(&changes, &before, PrinterProps { values: vec![] });
        assert_eq!(gone.not_taken, vec![("drawer_kick".into(), "V1".into(), "(missing)".into())]);
    }

    #[test]
    fn a_set_with_no_output_object_is_judged_by_the_read_back() {
        // The value took effect when the provider returned S_OK without an output object.
        assert_eq!(judge_set("Config:PanelButtons", None), Ok(SetStatus::NotReported));
        assert_eq!(judge_set("Config:PanelButtons", Some(None)), Ok(SetStatus::NotReported));
        assert_eq!(judge_set("Config:CashDrawer", Some(Some(0))), Ok(SetStatus::Ok));
        let changes = plan_changes(&[("panel_buttons", "V0")]).unwrap();
        let before = PrinterProps {
            values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
        };
        let took = report(
            &changes,
            &before,
            PrinterProps { values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V0".into())] },
        );
        assert!(took.not_taken.is_empty());
        assert!(took.also_changed.is_empty());
    }

    #[test]
    fn a_non_zero_return_value_fails_with_a_clear_message() {
        let e = judge_set("Config:CashDrawer", Some(Some(5))).unwrap_err();
        assert!(e.contains("Config:CashDrawer") && e.contains("error 5") && e.contains("access denied"), "{e}");
        let e = judge_set("Config:PanelButtons", Some(Some(87))).unwrap_err();
        assert!(e.contains("Config:PanelButtons") && e.contains("error 87"), "{e}");
        assert!(!e.contains("access denied"), "{e}");
        assert!(judge_set("Config:PanelButtons", Some(Some(u32::MAX))).is_err());
    }

    #[test]
    fn a_set_reported_fine_that_did_not_take_is_caught_by_the_read_back() {
        // No output object (NotReported) and ReturnValue 0 both leave the
        // verdict to the read back: a value that did not change is not taken.
        for status in [judge_set("Config:CashDrawer", None), judge_set("Config:CashDrawer", Some(Some(0)))] {
            assert!(status.is_ok());
            let changes = plan_changes(&[("drawer_kick", "V1")]).unwrap();
            let before = PrinterProps {
                values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
            };
            let after = PrinterProps {
                values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
            };
            let r = report(&changes, &before, after);
            assert_eq!(r.not_taken, vec![("drawer_kick".into(), "V1".into(), "V0".into())]);
        }
    }

    #[test]
    fn queue_names_are_checked() {
        assert!(check_queue_name("Rongta 80Series2 (ID-gd100000000000001)").is_ok());
        assert!(check_queue_name("").is_err());
        assert!(check_queue_name("a\0b").is_err());
        assert!(check_queue_name("a\nb").is_err());
        assert!(check_queue_name(&"x".repeat(221)).is_err());
        assert_eq!(value_label("V0"), "Off");
        assert_eq!(value_label("V1"), "On");
        assert_eq!(value_label("V9"), "(unknown)");
    }
}
