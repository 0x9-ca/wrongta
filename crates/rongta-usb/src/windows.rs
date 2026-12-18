//! Windows implementation: SetupAPI enumeration plus overlapped Win32 I/O.
//!
//! The original code opened devices by VID/PID and kept a single global
//! handle. This implementation enumerates every USB print interface, gives
//! each device an identity, and keeps independent handles per connection.

use std::ffi::OsStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::time::Duration;

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, SP_DEVICE_INTERFACE_DATA,
    SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_NO_MORE_ITEMS, GENERIC_READ, GENERIC_WRITE,
    HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{
    CancelIo, DeviceIoControl, GetOverlappedResult, OVERLAPPED,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::identity::{instance_from_path, vid_pid_from_path, DeviceId, Ieee1284Id};
use crate::usb_ids::is_known_printer;
use crate::UsbPrinter;

/// `GUID_DEVINTERFACE_USBPRINT` = {28d78fad-5a12-11d1-ae5b-0000f803a8c2}
pub const GUID_DEVINTERFACE_USBPRINT: GUID = GUID {
    data1: 0x28d78fad,
    data2: 0x5a12,
    data3: 0x11d1,
    data4: [0xae, 0x5b, 0x00, 0x00, 0xf8, 0x03, 0xa8, 0xc2],
};

/// `IOCTL_USBPRINT_GET_1284_ID`:
/// CTL_CODE(FILE_DEVICE_UNKNOWN, 0x800, METHOD_BUFFERED, FILE_ANY_ACCESS)
pub const IOCTL_USBPRINT_GET_1284_ID: u32 = 0x0022_2000;

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

/// Enumerate all connected USB printers, each with a stable identity.
pub fn enumerate() -> io::Result<Vec<UsbPrinter>> {
    let mut result = Vec::new();
    unsafe {
        let hdev = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_USBPRINT,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if hdev == -1 {
            return Err(last_error());
        }
        let mut index = 0;
        loop {
            let mut did: SP_DEVICE_INTERFACE_DATA = zeroed();
            did.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(
                hdev,
                null_mut(),
                &GUID_DEVINTERFACE_USBPRINT,
                index,
                &mut did,
            ) == 0
            {
                let err = GetLastError();
                if err == ERROR_NO_MORE_ITEMS {
                    break;
                }
                SetupDiDestroyDeviceInfoList(hdev);
                return Err(os_error(err));
            }
            index += 1;
            if let Some(printer) = inspect_interface(hdev, &did) {
                result.push(printer);
            }
        }
        SetupDiDestroyDeviceInfoList(hdev);
    }
    Ok(result)
}

unsafe fn inspect_interface(
    hdev: windows_sys::Win32::Devices::DeviceAndDriverInstallation::HDEVINFO,
    did: &SP_DEVICE_INTERFACE_DATA,
) -> Option<UsbPrinter> {
    let mut needed = 0u32;
    SetupDiGetDeviceInterfaceDetailW(hdev, did, null_mut(), 0, &mut needed, null_mut());
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u8; needed as usize];
    let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
    // The documented cbSize is 6 on 32-bit and 8 on 64-bit Windows.
    (*detail).cbSize = if size_of::<usize>() == 8 { 8 } else { 6 };
    let mut devinfo: SP_DEVINFO_DATA = zeroed();
    devinfo.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
    if SetupDiGetDeviceInterfaceDetailW(hdev, did, detail, needed, &mut needed, &mut devinfo) == 0 {
        return None;
    }
    let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
    let path = wide_ptr_to_string(path_ptr);
    let (vid, pid) = vid_pid_from_path(&path)?;
    if !is_known_printer(vid, pid) {
        return None;
    }
    let instance = instance_from_path(&path).unwrap_or_default();
    let id = query_1284_id(&path);
    let serial = id.as_ref().and_then(|i| i.serial().map(str::to_string));
    let device_id = DeviceId::from_parts(serial.as_deref(), &instance);
    Some(UsbPrinter {
        port_name: device_id.port_name(),
        id: device_id,
        path,
        instance,
        vid,
        pid,
        manufacturer: id.as_ref().and_then(|i| i.manufacturer.clone()),
        model: id.as_ref().and_then(|i| i.model.clone()),
        serial,
    })
}

/// Ask usbprint.sys for the IEEE-1284 device ID string.
unsafe fn query_1284_id(path: &str) -> Option<Ieee1284Id> {
    let path_w = wide(path);
    // A synchronous handle is enough for the control request.
    let handle = CreateFileW(
        path_w.as_ptr(),
        0,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        null(),
        OPEN_EXISTING,
        0,
        null_mut(),
    );
    if handle == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut buf = [0u8; 1024];
    let mut returned = 0u32;
    let ok = DeviceIoControl(
        handle,
        IOCTL_USBPRINT_GET_1284_ID,
        null_mut(),
        0,
        buf.as_mut_ptr() as *mut _,
        buf.len() as u32,
        &mut returned,
        null_mut(),
    );
    CloseHandle(handle);
    if ok == 0 || returned == 0 {
        return None;
    }
    let raw = String::from_utf8_lossy(&buf[..returned as usize])
        .trim_end_matches('\0')
        .to_string();
    Some(Ieee1284Id::parse(&raw))
}

/// One open printer handle with overlapped I/O and bounded waits.
pub struct Connection {
    handle: HANDLE,
    event: HANDLE,
    path: String,
    timeout: Duration,
}

// The handle is owned by the connection; sharing across threads is safe as
// long as the connection itself is only used from one thread at a time, which
// Rust's &mut rules enforce.
unsafe impl Send for Connection {}

impl Connection {
    pub fn open(path: &str) -> io::Result<Self> {
        let path_w = wide(path);
        unsafe {
            let handle = CreateFileW(
                path_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(last_error());
            }
            let event = CreateEventW(null_mut(), 0, 0, null());
            if event.is_null() {
                let err = last_error();
                CloseHandle(handle);
                return Err(err);
            }
            Ok(Connection {
                handle,
                event,
                path: path.to_string(),
                timeout: crate::DEFAULT_TIMEOUT,
            })
        }
    }

    pub fn device_path(&self) -> &str {
        &self.path
    }

    pub fn set_timeout(&mut self, timeout: Duration) {
        self.timeout = timeout;
    }

    fn write_once(&mut self, data: &[u8]) -> io::Result<usize> {
        unsafe {
            let mut ov: OVERLAPPED = zeroed();
            ov.hEvent = self.event;
            let mut written = 0u32;
            let ok = WriteFile(
                self.handle,
                data.as_ptr(),
                data.len() as u32,
                &mut written,
                &mut ov,
            );
            if ok != 0 {
                return Ok(written as usize);
            }
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return Err(os_error(err));
            }
            let wait = WaitForSingleObject(self.event, self.timeout.as_millis() as u32);
            if wait != WAIT_OBJECT_0 {
                CancelIo(self.handle);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out writing to printer",
                ));
            }
            if GetOverlappedResult(self.handle, &mut ov, &mut written, 0) == 0 {
                return Err(last_error());
            }
            Ok(written as usize)
        }
    }

    pub fn write_all(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let n = self.write_once(data)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "printer accepted 0 bytes",
                ));
            }
            data = &data[n..];
        }
        Ok(())
    }

    pub fn read(&mut self, buf: &mut [u8], timeout: Duration) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        unsafe {
            let mut ov: OVERLAPPED = zeroed();
            ov.hEvent = self.event;
            let mut read = 0u32;
            let ok = ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                &mut ov,
            );
            if ok != 0 {
                return Ok(read as usize);
            }
            let err = GetLastError();
            if err != ERROR_IO_PENDING {
                return Err(os_error(err));
            }
            let wait = WaitForSingleObject(self.event, timeout.as_millis() as u32);
            if wait != WAIT_OBJECT_0 {
                CancelIo(self.handle);
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "timed out reading from printer",
                ));
            }
            if GetOverlappedResult(self.handle, &mut ov, &mut read, 0) == 0 {
                return Err(last_error());
            }
            Ok(read as usize)
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        unsafe {
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
            if self.handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.handle);
            }
        }
    }
}
