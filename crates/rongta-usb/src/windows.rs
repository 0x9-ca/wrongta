//! Windows implementation: SetupAPI enumeration plus overlapped Win32 I/O.
//!
//! The original code opened devices by VID/PID and kept a single global
//! handle. This implementation enumerates every USB print interface, gives
//! each device an identity, and keeps independent handles per connection.
//!
//! Every overlapped request issued here is reaped before the function that
//! issued it returns: on timeout the request is cancelled with `CancelIoEx`
//! and then waited for with `GetOverlappedResult(.., TRUE)`, so the kernel
//! never writes into an `OVERLAPPED` or a buffer that has gone out of scope.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::mem::{align_of, offset_of, size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows_sys::core::{BOOL, GUID};
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, SetupDiGetDevicePropertyW, SetupDiOpenDeviceInterfaceRegKey,
    DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_HardwareIds,
    DEVPKEY_Device_LastArrivalDate, DEVPROPTYPE, DEVPROP_TYPE_FILETIME, DEVPROP_TYPE_STRING,
    DEVPROP_TYPE_STRING_LIST,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, DEVPROPKEY, ERROR_FILE_NOT_FOUND,
    ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
    GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, STATUS_PENDING, WAIT_ABANDONED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexExW, ReleaseMutex, ResetEvent, Sleep, WaitForSingleObject, INFINITE,
    MUTEX_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, HLOCAL};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, GetSecurityInfo, SE_REGISTRY_KEY,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSID,
};
use windows_sys::Win32::Storage::FileSystem::READ_CONTROL;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
    KEY_READ, KEY_WOW64_64KEY, REG_DWORD, REG_MULTI_SZ, REG_SZ,
};

use crate::id_query::IdCache;
use crate::identity::{clean_field, instance_from_path, vid_pid_from_path};
use crate::trust;
use crate::usb_ids::{
    is_handled, is_not_allowed_yet, opt_in_ids, OptInError, MAX_OPT_IN_BYTES, OPT_IN_KEY,
    OPT_IN_VALUE,
};
use crate::{normalize_device_key, timeout_to_ms, NotAllowedPrinter, UsbPrinter};

/// `GUID_DEVINTERFACE_USBPRINT` = {28d78fad-5a12-11d1-ae5b-0000f803a8c2}
pub const GUID_DEVINTERFACE_USBPRINT: GUID = GUID {
    data1: 0x28d78fad,
    data2: 0x5a12,
    data3: 0x11d1,
    data4: [0xae, 0x5b, 0x00, 0x00, 0xf8, 0x03, 0xa8, 0xc2],
};

/// `IOCTL_USBPRINT_GET_1284_ID` from the SDK's `usbprint.h`:
/// `CTL_CODE(FILE_DEVICE_UNKNOWN, USBPRINT_IOCTL_INDEX + 13, METHOD_BUFFERED,
/// FILE_ANY_ACCESS)` with `USBPRINT_IOCTL_INDEX == 0`.
pub const IOCTL_USBPRINT_GET_1284_ID: u32 = 0x0022_0034;

/// Bound for one 1284 ID request. The query is retried once, so a device
/// that never answers delays enumeration by at most about twice this.
const ID_QUERY_TIMEOUT: Duration = Duration::from_millis(1500);

// `interface_path` writes this structure into a byte buffer and passes its
// size as cbSize, which SetupAPI compares with the size of the fixed part in
// the SDK: packed on x86, padded to 8 bytes elsewhere. This fails to compile
// if a windows-sys update changes the definition.
const _: () = {
    let packed = cfg!(target_arch = "x86");
    assert!(size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() == if packed { 6 } else { 8 });
    assert!(align_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() == if packed { 1 } else { 4 });
    assert!(offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, cbSize) == 0);
    assert!(offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath) == 4);
};

/// DACL of the per-device lock mutex: full access for SYSTEM and
/// Administrators, `SYNCHRONIZE | MUTEX_MODIFY_STATE` (0x00100001) for
/// Interactive and Authenticated users. `P` blocks inherited ACEs.
const LOCK_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x00100001;;;IU)(A;;0x00100001;;;AU)";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn last_error() -> io::Error {
    // SAFETY: GetLastError has no preconditions.
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// Owned kernel handle, closed on drop.
#[derive(Debug)]
struct OwnedHandle(HANDLE);

// SAFETY: kernel handles are process-wide values; nothing here is tied to the
// creating thread (mutex ownership is handled by `DeviceLock`'s own thread).
unsafe impl Send for OwnedHandle {}

impl OwnedHandle {
    /// Wrap a handle returned by `CreateFileW` (failure: INVALID_HANDLE_VALUE).
    fn from_file(handle: HANDLE) -> io::Result<Self> {
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(last_error())
        } else {
            Ok(OwnedHandle(handle))
        }
    }

    /// Wrap a handle returned by `CreateEventW`/`CreateMutexExW` (failure: NULL).
    fn from_object(handle: HANDLE) -> io::Result<Self> {
        if handle.is_null() {
            Err(last_error())
        } else {
            Ok(OwnedHandle(handle))
        }
    }

    /// New unnamed manual-reset event, initially non-signalled.
    fn manual_event() -> io::Result<Self> {
        // SAFETY: no security attributes, no name; manual reset (TRUE).
        Self::from_object(unsafe { CreateEventW(null(), 1, 0, null()) })
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and owned exclusively by this value.
        unsafe { CloseHandle(self.0) };
    }
}

/// Device information set, destroyed on drop.
struct DevInfoList(HDEVINFO);

impl Drop for DevInfoList {
    fn drop(&mut self) {
        // SAFETY: the set was returned by SetupDiGetClassDevsW and is owned here.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

/// Issue one overlapped request and wait until the kernel is done with it.
///
/// `start` receives the `OVERLAPPED` and must issue exactly one request on
/// `handle` with it. On return the request has completed (successfully,
/// with an error, or cancelled), so the `OVERLAPPED` (a local here) and the
/// buffer the request uses (borrowed by the caller for the whole call) are
/// no longer referenced by the kernel.
///
/// Returns the number of bytes transferred, which may be non-zero even when
/// the result is an error (partial transfer before a timeout).
///
/// # Safety
///
/// `handle` must be a handle opened with `FILE_FLAG_OVERLAPPED`, `event` a
/// manual-reset event, and any buffer `start` hands to the kernel must stay
/// valid until this function returns.
unsafe fn overlapped_request(
    handle: HANDLE,
    event: HANDLE,
    timeout: Duration,
    what: &str,
    start: impl FnOnce(*mut OVERLAPPED) -> BOOL,
) -> (usize, io::Result<()>) {
    // SAFETY: `event` is a valid event handle (caller contract).
    if unsafe { ResetEvent(event) } == 0 {
        return (0, Err(last_error()));
    }
    // SAFETY: OVERLAPPED is plain data; all-zero is its documented initial state.
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = event;
    // The kernel writes to `ov` while the request is pending, so from here on
    // it is reached only through this one raw pointer, never a reference.
    let ov = &raw mut ov;

    // Why the request was cancelled, if it was.
    let mut cancelled: Option<io::Error> = None;
    if start(ov) == 0 {
        // SAFETY: no preconditions.
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            // The request was never queued; nothing to reap.
            return (0, Err(os_error(err)));
        }
        // SAFETY: valid event handle.
        let wait = unsafe { WaitForSingleObject(event, timeout_to_ms(timeout)) };
        if wait != WAIT_OBJECT_0 {
            cancelled = Some(if wait == WAIT_TIMEOUT {
                io::Error::new(io::ErrorKind::TimedOut, format!("timed out {what}"))
            } else {
                last_error()
            });
            // SAFETY: `ov` identifies our own pending request. ERROR_NOT_FOUND
            // (already completed) is fine: the request is reaped below either way.
            unsafe { CancelIoEx(handle, ov) };
        }
    }

    // Reap: wait for the (possibly cancelled) request to finish. This is the
    // step that makes returning safe.
    let mut transferred = 0u32;
    // SAFETY: `ov` is the OVERLAPPED of a request queued on `handle`.
    let ok = unsafe { GetOverlappedResult(handle, ov, &mut transferred, 1) };
    let reap_error = if ok == 0 {
        // SAFETY: no preconditions.
        Some(unsafe { GetLastError() })
    } else {
        None
    };
    // GetOverlappedResult can only fail to wait if waiting on the event
    // itself fails. Never leave with the request in flight, even then.
    loop {
        // SAFETY: `ov.Internal` is written by the kernel on completion; a
        // volatile read is the documented way to poll it
        // (HasOverlappedIoCompleted).
        let status = unsafe { std::ptr::read_volatile(&raw const (*ov).Internal) };
        if status != STATUS_PENDING as usize {
            break;
        }
        // SAFETY: no preconditions.
        unsafe { Sleep(1) };
    }

    let n = transferred as usize;
    match (reap_error, cancelled) {
        // Completed (possibly just before the cancel took effect).
        (None, _) => (n, Ok(())),
        // Cancelled (normally ERROR_OPERATION_ABORTED): report why.
        (Some(_), Some(why)) => (n, Err(why)),
        (Some(code), None) => (n, Err(os_error(code))),
    }
}

/// Clamp a buffer length to what one Win32 request can carry.
fn request_len(len: usize) -> u32 {
    u32::try_from(len).unwrap_or(u32::MAX)
}

/// Last known 1284 IDs of this process.
static ID_CACHE: IdCache = IdCache::new();

/// Enumerate all connected USB printers, each with a stable identity. With
/// `skip_failed`, a device that recently gave no complete answer to its ID
/// request is not asked again.
///
/// Conflicts are resolved by the caller (`crate::enumerate`).
pub fn enumerate(skip_failed: bool) -> io::Result<Vec<UsbPrinter>> {
    let opted_in = read_opted_in_ids().unwrap_or_default();
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    each_print_interface(|list, did| {
        if let Some(printer) = inspect_interface(list, did, &opted_in, skip_failed) {
            seen.insert(normalize_device_key(&printer.path));
            result.push(printer);
        }
    })?;
    // Forget devices that are gone, so a re-plugged device is queried afresh.
    ID_CACHE.retain(|key| seen.contains(key));
    Ok(result)
}

/// The connected printers that `enumerate` leaves out because their known USB
/// ID is not allowed. Reads only what Windows recorded about them: no device
/// is opened.
pub fn not_allowed_printers() -> io::Result<Vec<NotAllowedPrinter>> {
    let opted_in = read_opted_in_ids().unwrap_or_default();
    let mut result = Vec::new();
    each_print_interface(|list, did| {
        // SAFETY: plain data; cbSize is set below.
        let mut devinfo: SP_DEVINFO_DATA = unsafe { zeroed() };
        devinfo.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        let Some(path) = interface_path(list, did, &mut devinfo) else {
            return;
        };
        let Some((vid, pid)) = vid_pid_from_path(&path) else {
            return;
        };
        if !is_not_allowed_yet(vid, pid, &opted_in) {
            return;
        }
        result.push(NotAllowedPrinter {
            vid,
            pid,
            name: product_name(list, &devinfo),
            instance: instance_from_path(&path).unwrap_or(path),
            usb_port: usb_port_of(list, did),
        });
    })?;
    Ok(result)
}

/// Call `f` for the USB print interface of every connected device.
fn each_print_interface(
    mut f: impl FnMut(&DevInfoList, &SP_DEVICE_INTERFACE_DATA),
) -> io::Result<()> {
    // SAFETY: valid GUID pointer, no enumerator, no parent window.
    let hdev = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_USBPRINT,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if hdev == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(last_error());
    }
    let list = DevInfoList(hdev);
    let mut index = 0;
    loop {
        // SAFETY: plain data; cbSize is set below.
        let mut did: SP_DEVICE_INTERFACE_DATA = unsafe { zeroed() };
        did.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        // SAFETY: valid set and output struct.
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(
                list.0,
                null(),
                &GUID_DEVINTERFACE_USBPRINT,
                index,
                &mut did,
            )
        };
        if ok == 0 {
            // SAFETY: no preconditions.
            let err = unsafe { GetLastError() };
            if err == ERROR_NO_MORE_ITEMS {
                return Ok(());
            }
            return Err(os_error(err));
        }
        index += 1;
        f(&list, &did);
    }
}

/// Read the device interface path of one interface.
fn interface_path(
    list: &DevInfoList,
    did: &SP_DEVICE_INTERFACE_DATA,
    devinfo: &mut SP_DEVINFO_DATA,
) -> Option<String> {
    let header = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    let path_offset = offset_of!(SP_DEVICE_INTERFACE_DETAIL_DATA_W, DevicePath);
    let mut needed = 0u32;
    // SAFETY: size query with no output buffer.
    let ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(list.0, did, null_mut(), 0, &mut needed, null_mut())
    };
    // SAFETY: no preconditions.
    if ok != 0 || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER {
        return None;
    }
    let needed_bytes = needed as usize;
    if needed_bytes < header || needed_bytes > 64 * 1024 {
        return None;
    }
    // u32 storage gives the 4-byte alignment the structure needs on 64-bit.
    let mut buf = vec![0u32; needed_bytes.div_ceil(4)];
    let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
    // SAFETY: `buf` holds at least `header` bytes. cbSize is the size of the
    // fixed part (6 on x86, 8 on 64-bit), which is what size_of reports for
    // the windows-sys definitions. write_unaligned because the x86 struct is
    // packed.
    unsafe { std::ptr::addr_of_mut!((*detail).cbSize).write_unaligned(header as u32) };
    let buf_bytes = (buf.len() * 4) as u32;
    // SAFETY: `detail` points to `buf_bytes` writable bytes.
    let ok = unsafe {
        SetupDiGetDeviceInterfaceDetailW(list.0, did, detail, buf_bytes, null_mut(), devinfo)
    };
    if ok == 0 {
        return None;
    }
    let chars = (needed_bytes - path_offset) / 2;
    // SAFETY: `path_offset` is 4 (2-byte aligned) and `chars` u16 values fit
    // inside the `needed_bytes` written by SetupAPI.
    let wide = unsafe {
        std::slice::from_raw_parts(
            buf.as_ptr().cast::<u8>().add(path_offset).cast::<u16>(),
            chars,
        )
    };
    let len = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    Some(String::from_utf16_lossy(&wide[..len]))
}

/// `DEVPKEY_Device_LastArrivalDate` of a device, as a raw FILETIME.
fn last_arrival(list: &DevInfoList, devinfo: &SP_DEVINFO_DATA) -> Option<u64> {
    let mut ty: DEVPROPTYPE = 0;
    let mut value = [0u8; 8];
    // SAFETY: valid set/device element and an 8-byte output buffer.
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            list.0,
            devinfo,
            &DEVPKEY_Device_LastArrivalDate,
            &mut ty,
            value.as_mut_ptr(),
            value.len() as u32,
            null_mut(),
            0,
        )
    };
    (ok != 0 && ty == DEVPROP_TYPE_FILETIME).then(|| u64::from_le_bytes(value))
}

fn inspect_interface(
    list: &DevInfoList,
    did: &SP_DEVICE_INTERFACE_DATA,
    opted_in: &[(u16, u16)],
    skip_failed: bool,
) -> Option<UsbPrinter> {
    // SAFETY: plain data; cbSize is set below.
    let mut devinfo: SP_DEVINFO_DATA = unsafe { zeroed() };
    devinfo.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
    let path = interface_path(list, did, &mut devinfo)?;
    let (vid, pid) = vid_pid_from_path(&path)?;
    if !is_handled(vid, pid, opted_in) {
        return None;
    }
    // A path without an instance segment is malformed; the whole path is
    // still a unique key for the device.
    let instance = instance_from_path(&path).unwrap_or_else(|| path.clone());
    let id1284 = ID_CACHE.device_id(
        &normalize_device_key(&path),
        last_arrival(list, &devinfo),
        skip_failed,
        Instant::now,
        |buffer_len| query_1284_id(&path, buffer_len),
    );
    let mut printer = UsbPrinter::new(path, instance, vid, pid, id1284.as_ref());
    printer.id_query_failed = id1284.is_none();
    printer.usb_port = usb_port_of(list, did);
    printer.revision = hardware_revision(list, &devinfo);
    Some(printer)
}

/// Registry key handle, closed on drop.
struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: the key was opened by us and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// Read value `name` of `key` into `buf`. Returns the value type and the
/// data read, `Ok(None)` when there is no such value, or the error code.
fn reg_value<'a>(
    key: &RegKey,
    name: &str,
    buf: &'a mut [u8],
) -> Result<Option<(u32, &'a [u8])>, u32> {
    let name = wide(name);
    let mut ty = 0u32;
    let mut len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
    // SAFETY: open key, NUL-terminated name, `buf` writable for `len` bytes.
    let rc = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    match rc {
        ERROR_SUCCESS => Ok(buf.get(..len as usize).map(|data| (ty, data))),
        ERROR_FILE_NOT_FOUND => Ok(None),
        code => Err(code),
    }
}

/// UTF-16 text from little-endian bytes. A trailing odd byte is ignored.
fn utf16_units(data: &[u8]) -> impl Iterator<Item = u16> + '_ {
    data.as_chunks().0.iter().map(|&c| u16::from_le_bytes(c))
}

/// The base name of a USB port from its `Base Name` value. `USB` only when
/// the value is missing: a value that cannot be read or has another type may
/// name another port class, so it gives no name at all.
fn base_name(value: Result<Option<(u32, &[u8])>, u32>) -> Option<String> {
    match value {
        Ok(None) => Some(crate::USB_PORT_BASE.to_string()),
        Ok(Some((REG_SZ, data))) => {
            let units: Vec<u16> = utf16_units(data).take_while(|&u| u != 0).collect();
            String::from_utf16(&units).ok()
        }
        Ok(Some(_)) | Err(_) => None,
    }
}

/// The port Windows' USB port monitor shows for this interface (`USB001`),
/// from the `Base Name` and `Port Number` values of the interface's
/// `Device Parameters` key, where usbprint.sys records them.
fn usb_port_of(list: &DevInfoList, did: &SP_DEVICE_INTERFACE_DATA) -> Option<String> {
    // SAFETY: valid set and interface data; read-only access.
    let key = unsafe { SetupDiOpenDeviceInterfaceRegKey(list.0, did, 0, KEY_READ) };
    if key.is_null() || key == INVALID_HANDLE_VALUE as HKEY {
        return None;
    }
    let key = RegKey(key);
    let mut number = [0u8; 4];
    let number = match reg_value(&key, "Port Number", &mut number) {
        Ok(Some((REG_DWORD, data))) => u32::from_le_bytes(data.try_into().ok()?),
        _ => return None,
    };
    let mut base = [0u8; 64];
    let base = base_name(reg_value(&key, "Base Name", &mut base))?;
    crate::usb_port_name(&base, number)
}

/// A text property of a device, as Windows recorded it. `expected` is its
/// type: `DEVPROP_TYPE_STRING` or `DEVPROP_TYPE_STRING_LIST`.
fn text_property(
    list: &DevInfoList,
    devinfo: &SP_DEVINFO_DATA,
    property: &DEVPROPKEY,
    expected: DEVPROPTYPE,
) -> Option<String> {
    let mut ty: DEVPROPTYPE = 0;
    let mut buf = [0u8; 2048];
    let mut size = 0u32;
    // SAFETY: valid set/device element and an output buffer of that size.
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            list.0,
            devinfo,
            property,
            &mut ty,
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut size,
            0,
        )
    };
    if ok == 0 || ty != expected {
        return None;
    }
    let len = (size as usize).min(buf.len());
    let units: Vec<u16> = utf16_units(&buf[..len]).collect();
    Some(String::from_utf16_lossy(&units))
}

/// `bcdDevice` from the device's hardware IDs (`USB\VID_..&PID_..&REV_..`).
fn hardware_revision(list: &DevInfoList, devinfo: &SP_DEVINFO_DATA) -> Option<u16> {
    text_property(
        list,
        devinfo,
        &DEVPKEY_Device_HardwareIds,
        DEVPROP_TYPE_STRING_LIST,
    )?
    .split('\0')
    .find_map(crate::revision_from_hardware_id)
}

/// The product name from the device's USB descriptor, which Windows read
/// when the device was connected.
fn product_name(list: &DevInfoList, devinfo: &SP_DEVINFO_DATA) -> Option<String> {
    let name = text_property(
        list,
        devinfo,
        &DEVPKEY_Device_BusReportedDeviceDesc,
        DEVPROP_TYPE_STRING,
    )?;
    Some(clean_field(&name)).filter(|name| !name.is_empty())
}

/// Memory to free with `LocalFree` (null is allowed).
struct LocalMem(HLOCAL);

impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: allocated with LocalAlloc by the API that returned it.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// SID as an `S-1-...` string.
///
/// # Safety
/// `sid` must point to a valid SID.
unsafe fn sid_string(sid: PSID) -> Option<String> {
    let mut text: *mut u16 = null_mut();
    // SAFETY: valid SID, the string is freed with LocalFree.
    if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 || text.is_null() {
        return None;
    }
    let _free = LocalMem(text.cast());
    let mut len = 0usize;
    // SAFETY: NUL-terminated string from ConvertSidToStringSidW.
    unsafe {
        while *text.add(len) != 0 {
            len += 1;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(text, len)))
    }
}

/// True when the open key is owned by SYSTEM, Administrators or
/// TrustedInstaller and no DACL entry lets another account change it.
fn key_is_trusted(key: &RegKey) -> bool {
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid key handle opened with READ_CONTROL, the descriptor is
    // freed by LocalMem and owner and dacl point into it.
    let rc = unsafe {
        GetSecurityInfo(
            key.0 as HANDLE,
            SE_REGISTRY_KEY,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    let _free = LocalMem(descriptor);
    if rc != 0 || owner.is_null() || dacl.is_null() {
        return false;
    }
    // SAFETY: owner points into the descriptor.
    if !unsafe { sid_string(owner) }.is_some_and(|sid| trust::is_trusted_sid(&sid)) {
        return false;
    }
    // SAFETY: plain-data Win32 struct for which all-zero is valid.
    let mut sizes: ACL_SIZE_INFORMATION = unsafe { zeroed() };
    // SAFETY: valid ACL and correctly sized out buffer.
    if unsafe {
        GetAclInformation(
            dacl,
            (&mut sizes as *mut ACL_SIZE_INFORMATION).cast(),
            size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
    } == 0
    {
        return false;
    }
    for index in 0..sizes.AceCount {
        let mut ace: *mut std::ffi::c_void = null_mut();
        // SAFETY: index < AceCount, ace points into the ACL.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
            return false;
        }
        // SAFETY: every ACE starts with ACE_HEADER followed by the access
        // mask, a plain allow ACE has its SID right after the mask.
        let (header, mask) = unsafe {
            let header = (ace as *const ACE_HEADER).read_unaligned();
            let mask = (ace.cast::<u8>().add(4) as *const u32).read_unaligned();
            (header, mask)
        };
        // SAFETY: the count byte (offset 9) is read only when AceSize >= 16.
        let fits = header.AceSize >= 16
            && trust::allow_ace_sid_fits(header.AceSize, unsafe { *ace.cast::<u8>().add(9) });
        let sid = if header.AceType == trust::ACE_ACCESS_ALLOWED && fits {
            // SAFETY: SidStart of ACCESS_ALLOWED_ACE (offset 8), whole SID
            // inside the ACE.
            unsafe { sid_string(ace.cast::<u8>().add(8) as PSID) }
        } else {
            None
        };
        if trust::ace_grants_untrusted_write(
            header.AceType,
            header.AceFlags,
            mask,
            sid.as_deref(),
            trust::KEY_WRITE_RIGHTS,
        ) {
            return false;
        }
    }
    true
}

/// The administrator's opt-in list (see `crate::usb_ids`): empty when the
/// key or the value is missing, an error when the stored list is not used.
pub fn read_opted_in_ids() -> Result<Vec<(u16, u16)>, OptInError> {
    let path = wide(OPT_IN_KEY);
    let mut key: HKEY = null_mut();
    // SAFETY: NUL-terminated path and a valid out pointer.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            KEY_QUERY_VALUE | READ_CONTROL | KEY_WOW64_64KEY,
            &mut key,
        )
    };
    match rc {
        ERROR_SUCCESS => {}
        ERROR_FILE_NOT_FOUND => return Ok(Vec::new()),
        code => return Err(OptInError::Unreadable(code as i32)),
    }
    let key = RegKey(key);
    if !key_is_trusted(&key) {
        return Err(OptInError::Untrusted);
    }
    let mut data = vec![0u8; MAX_OPT_IN_BYTES];
    match reg_value(&key, OPT_IN_VALUE, &mut data) {
        Ok(None) => Ok(Vec::new()),
        Ok(Some((REG_MULTI_SZ, list))) => {
            let units: Vec<u16> = utf16_units(list).collect();
            Ok(opt_in_ids(String::from_utf16_lossy(&units).split('\0')))
        }
        Ok(Some(_)) => Err(OptInError::WrongType),
        Err(ERROR_MORE_DATA) => Err(OptInError::TooLarge),
        Err(code) => Err(OptInError::Unreadable(code as i32)),
    }
}

/// Ask usbprint.sys once for the IEEE-1284 device ID, with an output buffer
/// of `buffer_len` bytes. Returns the raw response.
fn query_1284_id(path: &str, buffer_len: usize) -> io::Result<Vec<u8>> {
    let path_w = wide(path);
    // Access 0 is enough for a FILE_ANY_ACCESS control code and never
    // conflicts with the handle a print job holds.
    // SAFETY: NUL-terminated path, no security attributes, no template.
    let handle = OwnedHandle::from_file(unsafe {
        CreateFileW(
            path_w.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            null_mut(),
        )
    })?;
    let event = OwnedHandle::manual_event()?;
    let mut buf = vec![0u8; buffer_len];
    let out = buf.as_mut_ptr();
    let out_len = request_len(buf.len());
    let start = |ov: *mut OVERLAPPED| {
        // SAFETY: METHOD_BUFFERED IOCTL with no input and `out_len` writable
        // output bytes; lpBytesReturned may be NULL when an OVERLAPPED is given.
        unsafe {
            DeviceIoControl(
                handle.0,
                IOCTL_USBPRINT_GET_1284_ID,
                null(),
                0,
                out.cast(),
                out_len,
                null_mut(),
                ov,
            )
        }
    };
    // SAFETY: overlapped handle and manual-reset event; `buf` lives until
    // after overlapped_request has reaped the request.
    let (n, result) = unsafe {
        overlapped_request(
            handle.0,
            event.0,
            ID_QUERY_TIMEOUT,
            "querying the device ID",
            start,
        )
    };
    result?;
    buf.truncate(n);
    Ok(buf)
}

/// One open printer handle with overlapped I/O and bounded waits.
pub struct Connection {
    handle: OwnedHandle,
    /// Manual-reset event, reset before every request.
    event: OwnedHandle,
    path: String,
    timeout: Duration,
}

impl Connection {
    pub fn open(path: &str) -> io::Result<Self> {
        let path_w = wide(path);
        // SAFETY: NUL-terminated path, no security attributes, no template.
        let handle = OwnedHandle::from_file(unsafe {
            CreateFileW(
                path_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        })?;
        let event = OwnedHandle::manual_event()?;
        Ok(Connection {
            handle,
            event,
            path: path.to_string(),
            timeout: crate::DEFAULT_TIMEOUT,
        })
    }

    pub fn device_path(&self) -> &str {
        &self.path
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    /// One `WriteFile` request; returns bytes transferred and the outcome.
    pub fn write_request(&mut self, data: &[u8]) -> (usize, io::Result<()>) {
        let handle = self.handle.0;
        let len = request_len(data.len());
        let start = |ov: *mut OVERLAPPED| {
            // SAFETY: `data` has at least `len` readable bytes.
            unsafe { WriteFile(handle, data.as_ptr(), len, null_mut(), ov) }
        };
        // SAFETY: overlapped handle, manual-reset event, and `data` is
        // borrowed for the whole call, which reaps the request.
        unsafe {
            overlapped_request(
                handle,
                self.event.0,
                self.timeout,
                "writing to printer",
                start,
            )
        }
    }

    /// One `ReadFile` request; returns bytes transferred and the outcome.
    pub fn read_request(&mut self, buf: &mut [u8], timeout: Duration) -> (usize, io::Result<()>) {
        let handle = self.handle.0;
        let len = request_len(buf.len());
        let ptr = buf.as_mut_ptr();
        let start = |ov: *mut OVERLAPPED| {
            // SAFETY: `ptr` has at least `len` writable bytes.
            unsafe { ReadFile(handle, ptr, len, null_mut(), ov) }
        };
        // SAFETY: overlapped handle, manual-reset event, and `buf` is
        // mutably borrowed for the whole call, which reaps the request.
        let (n, result) = unsafe {
            overlapped_request(handle, self.event.0, timeout, "reading from printer", start)
        };
        (n.min(buf.len()), result)
    }
}

/// Security descriptor built from SDDL, freed with `LocalFree`.
struct SddlDescriptor(PSECURITY_DESCRIPTOR);

impl SddlDescriptor {
    fn new(sddl: &str) -> io::Result<Self> {
        let sddl_w = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: NUL-terminated SDDL and a valid out pointer.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(last_error());
        }
        Ok(SddlDescriptor(sd))
    }
}

impl Drop for SddlDescriptor {
    fn drop(&mut self) {
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW
        // with LocalAlloc and owned here.
        unsafe { LocalFree(self.0) };
    }
}

/// Named-mutex device lock (see `crate::DeviceLock`).
///
/// A mutex is owned by the thread that acquired it and can only be released
/// by that thread. The guard may be dropped on another thread, so a helper
/// thread acquires, holds and releases the mutex; dropping the guard tells it
/// to release and joins it.
#[derive(Debug)]
pub struct DeviceLock {
    release: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    abandoned: bool,
}

impl DeviceLock {
    pub fn acquire(name: &str, timeout: Duration) -> io::Result<Self> {
        // Zero means "try once"; never INFINITE.
        let wait_ms = u32::try_from(timeout.as_millis())
            .unwrap_or(INFINITE - 1)
            .min(INFINITE - 1);
        let sd = SddlDescriptor::new(LOCK_SDDL)?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let name_w = wide(name);
        // CreateMutexExW (unlike CreateMutexW) opens an existing mutex with
        // only the rights requested, which the DACL grants to normal users.
        // SAFETY: valid attributes and NUL-terminated name; not initially owned.
        let mutex = OwnedHandle::from_object(unsafe {
            CreateMutexExW(
                &sa,
                name_w.as_ptr(),
                0,
                SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE,
            )
        })
        .map_err(|e| io::Error::new(e.kind(), format!("cannot open device lock {name}: {e}")))?;
        drop(sd);

        // Sends whether the mutex was abandoned.
        let (acquired_tx, acquired_rx) = mpsc::sync_channel::<io::Result<bool>>(1);
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("rongta-device-lock".into())
            .stack_size(64 * 1024)
            .spawn(move || {
                let mutex = mutex;
                // SAFETY: valid mutex handle with SYNCHRONIZE access.
                let wait = unsafe { WaitForSingleObject(mutex.0, wait_ms) };
                let result = match wait {
                    WAIT_OBJECT_0 => Ok(false),
                    // An abandoned mutex is owned by us now. Its previous
                    // holder died, which ends its requests to the device, but
                    // the printer can still wait for the rest of its data
                    // (`crate::DeviceLock::was_abandoned`).
                    WAIT_ABANDONED => Ok(true),
                    WAIT_TIMEOUT => Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "printer is busy: another program holds the device lock",
                    )),
                    _ => Err(last_error()),
                };
                let owned = result.is_ok();
                let delivered = acquired_tx.send(result).is_ok();
                if owned {
                    if delivered {
                        // Returns when the guard is dropped (sender gone).
                        let _ = release_rx.recv();
                    }
                    // SAFETY: this thread owns the mutex; MUTEX_MODIFY_STATE held.
                    unsafe { ReleaseMutex(mutex.0) };
                }
            })?;
        match acquired_rx.recv() {
            Ok(Ok(abandoned)) => Ok(DeviceLock {
                release: Some(release_tx),
                thread: Some(thread),
                abandoned,
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err(io::Error::other("device lock thread exited unexpectedly"))
            }
        }
    }

    pub fn was_abandoned(&self) -> bool {
        self.abandoned
    }
}

impl Drop for DeviceLock {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
