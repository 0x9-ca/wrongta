//! Windows driver, port monitor and queue installation.
//!
//! Everything here runs elevated. The Microsoft UniDrv components are inbox
//! files, so only our GPD (generated from `rongta-settings`) and the port
//! monitor DLL are installed.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_PRINTER_DRIVER_ALREADY_INSTALLED, ERROR_PRINT_MONITOR_ALREADY_INSTALLED,
    HANDLE,
};
use windows_sys::Win32::Graphics::Printing::{
    AddMonitorW, AddPrinterDriverExW, AddPrinterW, ClosePrinter, DeleteMonitorW, DeletePrinter,
    EnumMonitorsW, EnumPrintersW, OpenPrinterW, APD_COPY_ALL_FILES, APD_COPY_NEW_FILES,
    DRIVER_INFO_3W, MONITOR_INFO_2W, PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_2W,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use rongta_mon::registry::{self, PortConfig};
use rongta_settings::PrinterSettings;
use rongta_usb::UsbPrinter;

use crate::gpd::{generate_gpd, generate_ini, port_settings, GpdConfig, OEM_UI_DLL};
use crate::models::{model_for_printer, queue_name, DriverVariant, DRIVER_VARIANTS};

/// Name under which the port monitor is registered with the spooler.
pub const MONITOR_NAME: &str = "RongtaUSB Printer Monitor";
/// File name of the port monitor DLL inside the system directory.
pub const MONITOR_DLL: &str = "rongta_mon.dll";

/// Where the generated driver files are staged.
pub fn staging_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("Rongta").join("driver")
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn multi_sz(items: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for item in items {
        out.extend(item.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

fn last_error(context: &str) -> String {
    let code = unsafe { GetLastError() };
    format!(
        "{context} failed: {} (error {code})",
        io::Error::from_raw_os_error(code as i32)
    )
}

fn system_dir() -> Result<PathBuf, String> {
    let mut buf = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return Err("cannot locate the Windows system directory".into());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
}

/// Result of an installation run.
#[derive(Debug, Default, Clone)]
pub struct InstallReport {
    pub monitor: bool,
    pub drivers: Vec<String>,
    pub queues: Vec<String>,
    pub errors: Vec<String>,
}

impl InstallReport {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn summary(&self) -> String {
        let mut out = String::new();
        if self.monitor {
            out.push_str("port monitor installed\n");
        }
        for driver in &self.drivers {
            out.push_str(&format!("driver: {driver}\n"));
        }
        for queue in &self.queues {
            out.push_str(&format!("queue: {queue}\n"));
        }
        for error in &self.errors {
            out.push_str(&format!("error: {error}\n"));
        }
        out
    }
}

/// True when the Rongta port monitor is registered with the spooler.
pub fn monitor_registered() -> bool {
    unsafe {
        let mut needed = 0u32;
        let mut returned = 0u32;
        EnumMonitorsW(null(), 2, null_mut(), 0, &mut needed, &mut returned);
        if needed == 0 {
            return false;
        }
        let mut buf = vec![0u8; needed as usize];
        if EnumMonitorsW(
            null(),
            2,
            buf.as_mut_ptr(),
            needed,
            &mut needed,
            &mut returned,
        ) == 0
        {
            return false;
        }
        let entries = buf.as_ptr() as *const MONITOR_INFO_2W;
        let wanted = wide(MONITOR_NAME);
        (0..returned as usize).any(|i| {
            let entry = &*entries.add(i);
            if entry.pName.is_null() {
                return false;
            }
            let mut len = 0;
            while *entry.pName.add(len) != 0 {
                len += 1;
            }
            std::slice::from_raw_parts(entry.pName, len) == &wanted[..len]
        })
    }
}

/// Copy the monitor DLL into System32 and register it with the spooler.
pub fn install_monitor(dll: &Path) -> Result<(), String> {
    if !dll.is_file() {
        return Err(format!("{} does not exist", dll.display()));
    }
    let dest = system_dir()?.join(MONITOR_DLL);
    std::fs::copy(dll, &dest)
        .map_err(|e| format!("cannot copy {} to {}: {e}", dll.display(), dest.display()))?;
    let mut name = wide(MONITOR_NAME);
    let mut dll_name = wide(MONITOR_DLL);
    let info = MONITOR_INFO_2W {
        pName: name.as_mut_ptr(),
        pEnvironment: null_mut(),
        pDLLName: dll_name.as_mut_ptr(),
    };
    let ok = unsafe { AddMonitorW(null(), 2, &info as *const _ as *const u8) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code != ERROR_PRINT_MONITOR_ALREADY_INSTALLED {
            return Err(last_error("AddMonitor"));
        }
    }
    Ok(())
}

/// Remove the port monitor registration.
pub fn remove_monitor() -> Result<(), String> {
    let mut name = wide(MONITOR_NAME);
    let ok = unsafe { DeleteMonitorW(null(), null(), name.as_mut_ptr()) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        // 2 = ERROR_FILE_NOT_FOUND: nothing to remove.
        if code != 2 {
            return Err(last_error("DeleteMonitor"));
        }
    }
    Ok(())
}

/// Write the GPD for every driver variant into the staging directory and
/// copy the inbox UniDrv files next to it.
///
/// Keeping all files in one directory lets `AddPrinterDriverExW` copy a
/// consistent set into the driver store with `APD_COPY_ALL_FILES`.
pub fn stage_driver_files() -> Result<Vec<(DriverVariant, PathBuf)>, String> {
    let dir = staging_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let sys = system_dir()?;
    for name in ["UNIDRV.DLL", "UNIDRVUI.DLL", "UNIRES.DLL"] {
        let source = sys.join(name);
        let dest = dir.join(name);
        std::fs::copy(&source, &dest).map_err(|e| {
            format!(
                "cannot copy {} to {}: {e}",
                source.display(),
                dest.display()
            )
        })?;
    }
    // The OEM UI plug-in ships next to rongta-tool.exe.
    let ui_dll = std::env::current_exe()
        .map_err(|e| format!("cannot locate rongta-tool.exe: {e}"))?
        .parent()
        .map(|parent| parent.join(OEM_UI_DLL))
        .ok_or_else(|| "cannot locate the directory of rongta-tool.exe".to_string())?;
    if !ui_dll.is_file() {
        return Err(format!(
            "{} is missing; it must be installed next to rongta-tool.exe",
            ui_dll.display()
        ));
    }
    std::fs::copy(&ui_dll, dir.join(OEM_UI_DLL))
        .map_err(|e| format!("cannot copy {}: {e}", ui_dll.display()))?;

    let mut files = Vec::new();
    for variant in DRIVER_VARIANTS {
        let config = GpdConfig::for_variant(variant);
        let path = dir.join(config.file_name());
        std::fs::write(&path, generate_gpd(&config))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        let ini = dir.join(config.ini_file_name());
        std::fs::write(&ini, generate_ini())
            .map_err(|e| format!("cannot write {}: {e}", ini.display()))?;
        files.push((*variant, path));
    }
    Ok(files)
}

fn install_driver(variant: &DriverVariant, gpd: &Path) -> Result<(), String> {
    let dir = staging_dir();
    let unidrv = dir.join("UNIDRV.DLL");
    let unidrvui = dir.join("UNIDRVUI.DLL");
    let mut name = wide(variant.name);
    let mut driver_path = wide(&unidrv.to_string_lossy());
    let mut data_file = wide(&gpd.to_string_lossy());
    let mut config_file = wide(&unidrvui.to_string_lossy());
    let mut monitor = wide(MONITOR_NAME);
    let mut datatype = wide("RAW");
    let gpd_name = gpd
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let ini_name = gpd_name.replace(".GPD", ".INI");
    let mut dependent = multi_sz(&[
        "UNIDRV.DLL".to_string(),
        "UNIDRVUI.DLL".to_string(),
        "UNIRES.DLL".to_string(),
        gpd_name,
        ini_name,
        OEM_UI_DLL.to_string(),
    ]);
    let info = DRIVER_INFO_3W {
        cVersion: 3,
        pName: name.as_mut_ptr(),
        pEnvironment: null_mut(),
        pDriverPath: driver_path.as_mut_ptr(),
        pDataFile: data_file.as_mut_ptr(),
        pConfigFile: config_file.as_mut_ptr(),
        pHelpFile: null_mut(),
        pDependentFiles: dependent.as_mut_ptr(),
        pMonitorName: monitor.as_mut_ptr(),
        pDefaultDataType: datatype.as_mut_ptr(),
    };
    let ok = unsafe {
        AddPrinterDriverExW(
            null(),
            3,
            &info as *const _ as *const u8,
            APD_COPY_ALL_FILES,
        )
    };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_PRINTER_DRIVER_ALREADY_INSTALLED {
            // Refresh the files of an existing driver when possible.
            unsafe {
                AddPrinterDriverExW(
                    null(),
                    3,
                    &info as *const _ as *const u8,
                    APD_COPY_NEW_FILES,
                );
            }
        } else {
            return Err(format!(
                "AddPrinterDriverEx({}): {}",
                variant.name,
                io::Error::from_raw_os_error(code as i32)
            ));
        }
    }
    Ok(())
}

/// Copy the GUI next to the installed driver data and remember its path so
/// the OEM UI property page can start it.
fn install_tool_copy() -> Result<PathBuf, String> {
    let source = std::env::current_exe()
        .map_err(|e| format!("cannot locate rongta-tool.exe: {e}"))?
        .parent()
        .map(|parent| parent.join("rongta-gui.exe"))
        .ok_or_else(|| "cannot locate the directory of rongta-tool.exe".to_string())?;
    if !source.is_file() {
        return Err(format!("{} is missing", source.display()));
    }
    let target_dir = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Rongta");
    std::fs::create_dir_all(&target_dir)
        .map_err(|e| format!("cannot create {}: {e}", target_dir.display()))?;
    let target = target_dir.join("rongta-gui.exe");
    std::fs::copy(&source, &target).map_err(|e| {
        format!(
            "cannot copy {} to {}: {e}",
            source.display(),
            target.display()
        )
    })?;
    registry::save_global("ToolPath", &target.to_string_lossy());
    Ok(target)
}

/// Generate and register every driver variant.
pub fn install_drivers() -> Result<Vec<String>, String> {
    let files = stage_driver_files()?;
    let mut installed = Vec::new();
    for (variant, path) in files {
        install_driver(&variant, &path)?;
        installed.push(variant.name.to_string());
    }
    Ok(installed)
}

fn queue_exists(name: &str) -> bool {
    all_queue_names()
        .map(|q| q.iter().any(|n| n.eq_ignore_ascii_case(name)))
        .unwrap_or(false)
}

/// Every local queue name, regardless of driver.
fn all_queue_names() -> Result<Vec<String>, String> {
    Ok(enum_local_printers()?
        .into_iter()
        .map(|(name, _)| name)
        .collect())
}

/// Names and driver names of the local print queues.
fn enum_local_printers() -> Result<Vec<(String, String)>, String> {
    unsafe {
        let mut needed = 0u32;
        let mut returned = 0u32;
        EnumPrintersW(
            PRINTER_ENUM_LOCAL,
            null(),
            2,
            null_mut(),
            0,
            &mut needed,
            &mut returned,
        );
        if needed == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; needed as usize];
        if EnumPrintersW(
            PRINTER_ENUM_LOCAL,
            null(),
            2,
            buf.as_mut_ptr(),
            needed,
            &mut needed,
            &mut returned,
        ) == 0
        {
            return Err(last_error("EnumPrinters"));
        }
        let entries = buf.as_ptr() as *const PRINTER_INFO_2W;
        let mut result = Vec::new();
        for i in 0..returned as usize {
            let entry = &*entries.add(i);
            if entry.pPrinterName.is_null() {
                continue;
            }
            let driver = if entry.pDriverName.is_null() {
                String::new()
            } else {
                wide_ptr_to_string(entry.pDriverName)
            };
            result.push((wide_ptr_to_string(entry.pPrinterName), driver));
        }
        Ok(result)
    }
}

/// Register the port and create a normal Windows print queue for it.
pub fn create_queue(printer: &UsbPrinter, settings: &PrinterSettings) -> Result<String, String> {
    let model = model_for_printer(printer);
    let variant = DriverVariant::for_model(&model);
    let mut name = queue_name(printer);
    let mut attempt = 1;
    while queue_exists(&name) {
        attempt += 1;
        name = format!("{} ({attempt})", queue_name(printer));
    }

    // Make the port visible to the spooler even when the printer is unplugged.
    let config = PortConfig {
        identity: Some(printer.id.to_string()),
        device_path: Some(printer.path.clone()),
        timeout_ms: Some(3000),
    };
    if !registry::save_port(&printer.port_name, &config) {
        return Err(format!(
            "cannot store port {} in the registry",
            printer.port_name
        ));
    }
    for (key, value) in port_settings(settings) {
        registry::save_setting(&printer.port_name, &key, &value);
    }

    let mut name_w = wide(&name);
    let mut port_w = wide(&printer.port_name);
    let mut driver_w = wide(variant.name);
    let mut processor_w = wide("WinPrint");
    let mut datatype_w = wide("RAW");
    let info = PRINTER_INFO_2W {
        pServerName: null_mut(),
        pPrinterName: name_w.as_mut_ptr(),
        pShareName: null_mut(),
        pPortName: port_w.as_mut_ptr(),
        pDriverName: driver_w.as_mut_ptr(),
        pComment: null_mut(),
        pLocation: null_mut(),
        pDevMode: null_mut(),
        pSepFile: null_mut(),
        pPrintProcessor: processor_w.as_mut_ptr(),
        pDatatype: datatype_w.as_mut_ptr(),
        pParameters: null_mut(),
        pSecurityDescriptor: null_mut(),
        Attributes: 0,
        Priority: 0,
        DefaultPriority: 0,
        StartTime: 0,
        UntilTime: 0,
        Status: 0,
        cJobs: 0,
        AveragePPM: 0,
    };
    let handle: HANDLE = unsafe { AddPrinterW(null(), 2, &info as *const _ as *const u8) };
    if handle.is_null() {
        return Err(last_error(&format!("AddPrinter({name})")));
    }
    Ok(name)
}

/// Names of queues that use one of our drivers.
pub fn list_queues() -> Result<Vec<String>, String> {
    Ok(enum_local_printers()?
        .into_iter()
        .filter(|(_, driver)| driver.starts_with("Rongta Receipt"))
        .map(|(name, _)| name)
        .collect())
}

unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    let mut len = 0;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
}

/// Delete one queue.
pub fn remove_queue(name: &str) -> Result<(), String> {
    let mut name_w = wide(name);
    let mut handle = PRINTER_HANDLE::default();
    let ok = unsafe { OpenPrinterW(name_w.as_mut_ptr(), &mut handle, null()) };
    if ok == 0 {
        return Err(last_error(&format!("OpenPrinter({name})")));
    }
    let ok = unsafe { DeletePrinter(handle) };
    unsafe { ClosePrinter(handle) };
    if ok == 0 {
        return Err(last_error(&format!("DeletePrinter({name})")));
    }
    Ok(())
}

/// Delete every Rongta queue.
pub fn remove_all_queues() -> Result<Vec<String>, String> {
    let queues = list_queues()?;
    let mut removed = Vec::new();
    for queue in queues {
        remove_queue(&queue)?;
        removed.push(queue);
    }
    Ok(removed)
}

/// Install the monitor, all driver variants and one queue per printer.
pub fn install_all(
    monitor_dll: Option<&Path>,
    printers: &[UsbPrinter],
    settings_for: impl Fn(&UsbPrinter) -> PrinterSettings,
) -> InstallReport {
    let mut report = InstallReport::default();
    if let Err(e) = install_tool_copy() {
        report.errors.push(e);
    }
    if let Some(dll) = monitor_dll {
        match install_monitor(dll) {
            Ok(()) => report.monitor = true,
            Err(e) => report.errors.push(e),
        }
    } else if monitor_registered() {
        report.monitor = true;
    } else {
        report
            .errors
            .push("the Rongta port monitor is not installed".into());
    }
    match install_drivers() {
        Ok(drivers) => report.drivers = drivers,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    }
    for printer in printers {
        match create_queue(printer, &settings_for(printer)) {
            Ok(name) => report.queues.push(name),
            Err(e) => report.errors.push(e),
        }
    }
    report
}
