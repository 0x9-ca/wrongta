//! The USB crate filters devices by model before reading their ports.
//! Check every present USB printer interface because any model can use a port.

use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiOpenDeviceInterfaceRegKey, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA,
};
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Graphics::Printing::GUID_DEVINTERFACE_USBPRINT;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegGetValueW, HKEY, KEY_QUERY_VALUE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

use crate::wide::{is_usb_base_name, to_wide};

struct Interfaces(HDEVINFO);

impl Drop for Interfaces {
    fn drop(&mut self) {
        // SAFETY: This set came from SetupDiGetClassDevsW and is released once.
        unsafe { SetupDiDestroyDeviceInfoList(self.0) };
    }
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: This interface key is owned by the wrapper.
        unsafe { RegCloseKey(self.0) };
    }
}

fn port(list: &Interfaces, interface: &SP_DEVICE_INTERFACE_DATA) -> Option<String> {
    // SAFETY: The interface belongs to this live set and only query access is requested.
    let key = unsafe { SetupDiOpenDeviceInterfaceRegKey(list.0, interface, 0, KEY_QUERY_VALUE) };
    if key.is_null() || key == INVALID_HANDLE_VALUE as HKEY {
        return None;
    }
    let key = Key(key);
    let mut number = 0u32;
    let mut size = 4;
    // SAFETY: The name is NUL-terminated and the DWORD holds four bytes.
    let status = unsafe {
        RegGetValueW(
            key.0,
            null(),
            to_wide("Port Number").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut number as *mut u32).cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS || size != 4 {
        return None;
    }
    let mut base = [0u16; 4];
    size = std::mem::size_of_val(&base) as u32;
    // SAFETY: The name is NUL-terminated and size describes the writable buffer in bytes.
    let status = unsafe {
        RegGetValueW(
            key.0,
            null(),
            to_wide("Base Name").as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            base.as_mut_ptr().cast(),
            &mut size,
        )
    };
    let value = match status {
        ERROR_FILE_NOT_FOUND => None,
        ERROR_SUCCESS if size.is_multiple_of(2) => Some(base.get(..size as usize / 2)?),
        _ => return None,
    };
    if !is_usb_base_name(value) {
        return None;
    }
    rongta_usb::usb_port_name(rongta_usb::USB_PORT_BASE, number)
}

pub fn connected_ports() -> std::io::Result<Vec<Option<String>>> {
    // SAFETY: The class GUID is valid and the optional filters are null.
    let set = unsafe {
        SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_USBPRINT,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if set == INVALID_HANDLE_VALUE as HDEVINFO {
        return Err(std::io::Error::last_os_error());
    }
    let list = Interfaces(set);
    let mut ports = Vec::new();
    for index in 0..=u32::MAX {
        let mut interface = SP_DEVICE_INTERFACE_DATA {
            cbSize: std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
            ..Default::default()
        };
        // SAFETY: The set is open and the output structure has the required size.
        if unsafe {
            SetupDiEnumDeviceInterfaces(
                list.0,
                null(),
                &GUID_DEVINTERFACE_USBPRINT,
                index,
                &mut interface,
            )
        } == 0
        {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_MORE_ITEMS {
                return Ok(ports);
            }
            return Err(std::io::Error::from_raw_os_error(code as i32));
        }
        ports.push(port(&list, &interface));
    }
    Err(std::io::Error::other(
        "The USB printer interface count exceeds the Windows index range.",
    ))
}
