//! Windows driver, port monitor and queue installation.
//!
//! Everything here runs elevated and refuses to run when the installer's
//! architecture differs from the native one (a 32-bit installer on 64-bit
//! Windows would write to `SysWOW64` and register drivers for an
//! environment the spooler cannot use).
//!
//! # Files
//!
//! * `%SystemRoot%\System32\rongta_mon.dll`: the port monitor. A loaded
//!   monitor is replaced by renaming the old DLL aside (deleted at reboot);
//!   the new one is loaded at the next spooler start.
//! * `%ProgramFiles%\Rongta`: `rongta-gui.exe` (started by the OEM property
//!   page, which finds it through the known-folder API; the `ToolPath`
//!   registry value is still written but nothing reads it), `rongta_ui.dll`,
//!   `rongta_mon.dll` and `rongta-tool.exe`. The folder gets a protected
//!   DACL: only Administrators and SYSTEM can write to it.
//! * Driver files are staged in a fresh sub folder of it named
//!   `staging-<pid>-<nanoseconds>` (predictable, not random: creation fails
//!   if it already exists, and only administrators can create folders
//!   there), handed to `AddPrinterDriverExW` (which copies them into the
//!   spooler's driver directory) and deleted afterwards.
//!
//! # UniDrv core files
//!
//! `UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` are not in `System32` on
//! current Windows; they ship in the inbox `ntprint.inf` driver package.
//! They are taken, in this order, from the driver-store folder of
//! `ntprint.inf` (as reported by `SetupGetInfDriverStoreLocationW`, or found
//! by scanning `DriverStore\FileRepository`), from the spooler's driver
//! directory (`spool\drivers\<env>\3`, present once any UniDrv-based driver
//! is installed), and finally from `System32` (older Windows). A
//! package-aware install (an INF with `Include=ntprint.inf` /
//! `Needs=UNIDRV.OEM`) would let the spooler resolve them itself, but it
//! requires a signed catalog (Authenticode with a certificate the machine
//! trusts, or Microsoft/WHQL signing for Windows Update), which this project
//! does not ship; neither variant has been tested. The non-package install
//! used here (`AddPrinterDriverExW`, `DRIVER_INFO_3`) needs no signature at
//! all, which is why code signing is optional. Its costs: the driver cannot
//! be distributed through Windows Update and Point and Print cannot install
//! it as a package. (Point and Print needs an administrator for any driver
//! under the default `RestrictDriverInstallationToAdministrators=1`, and
//! Windows Protected Print Mode excludes every third-party driver.)

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::SetupGetInfDriverStoreLocationW;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_PRINTER_DRIVER_ALREADY_INSTALLED,
    ERROR_PRINT_MONITOR_ALREADY_INSTALLED, ERROR_PRINT_MONITOR_IN_USE, ERROR_UNKNOWN_PORT,
    ERROR_UNKNOWN_PRINT_MONITOR, HANDLE,
};
use windows_sys::Win32::Graphics::Printing::{
    AddMonitorW, AddPrinterDriverExW, AddPrinterW, ClosePrinter, DeleteMonitorW, DeletePrinter,
    EnumMonitorsW, EnumPortsW, EnumPrintersW, GetPrinterDriverDirectoryW, GetPrinterW,
    OpenPrinterW, SetPrinterW, APD_COPY_ALL_FILES, APD_COPY_NEW_FILES, DRIVER_INFO_3W,
    MONITOR_INFO_2W, PORT_INFO_1W, PRINTER_ALL_ACCESS, PRINTER_DEFAULTSW, PRINTER_ENUM_LOCAL,
    PRINTER_HANDLE, PRINTER_INFO_2W, PRINTER_INFO_5W,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process};

use rongta_monreg::registry::{self, PortConfig};
use rongta_settings::PrinterSettings;
use rongta_usb::UsbPrinter;

use crate::arch::{mismatch_message, Machine};
use crate::gpd::{generate_gpd, generate_ini, port_settings, GpdConfig, OEM_UI_DLL};
use crate::models::{
    model_for_printer, queue_name, unique_queue_name, DriverVariant, DRIVER_VARIANTS,
};
use crate::queues::{plan_queue, QueueInfo, QueuePlan};
use crate::secure_fs::{
    check_binary, create_secure_dir, ensure_secure_dir, install_file, path_wide, program_files_dir,
    unique_suffix, FileUpdate,
};
use crate::wide::{multi_sz, string_in_buffer, to_wide, wide_eq};

pub use crate::secure_fs::FileRemoval;

/// Name under which the port monitor is registered with the spooler, and
/// file name of the port monitor DLL inside the system directory.
pub use rongta_monreg::{MONITOR_DLL, MONITOR_NAME};

/// File name of the GUI, started by the OEM property page.
pub const GUI_EXE: &str = "rongta-gui.exe";
/// File name of the command-line tool.
pub const TOOL_EXE: &str = "rongta-tool.exe";
/// Name of the installation folder below `%ProgramFiles%`.
pub const INSTALL_DIR_NAME: &str = "Rongta";
/// The inbox UniDrv files every driver variant depends on.
const UNIDRV_FILES: [&str; 3] = ["UNIDRV.DLL", "UNIDRVUI.DLL", "UNIRES.DLL"];

/// Format a Win32 error code.
fn os_error(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn error_text(context: &str, code: u32) -> String {
    format!("{context} failed: {} (error {code})", os_error(code))
}

fn last_error() -> u32 {
    // SAFETY: trivially safe.
    unsafe { GetLastError() }
}

// -- Architecture -------------------------------------------------------------

/// The native architecture of the running Windows.
pub fn native_machine() -> io::Result<Machine> {
    type IsWow64Process2Fn = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> i32;
    let kernel32 = to_wide("kernel32.dll");
    // SAFETY: kernel32 is always loaded; the name is NUL-terminated.
    let module = unsafe { GetModuleHandleW(kernel32.as_ptr()) };
    let proc = if module.is_null() {
        None
    } else {
        // SAFETY: valid module handle and NUL-terminated ANSI name.
        unsafe { GetProcAddress(module, c"IsWow64Process2".as_ptr().cast()) }
    };
    if let Some(proc) = proc {
        // SAFETY: IsWow64Process2 has exactly this signature
        // (HANDLE, USHORT*, USHORT*) -> BOOL.
        let is_wow64_process2: IsWow64Process2Fn = unsafe { std::mem::transmute(proc) };
        let (mut process, mut native) = (0u16, 0u16);
        // SAFETY: pseudo handle of the current process and valid out pointers.
        if unsafe { is_wow64_process2(GetCurrentProcess(), &mut process, &mut native) } == 0 {
            return Err(io::Error::last_os_error());
        }
        return Machine::from_image_file_machine(native).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported Windows architecture (machine 0x{native:04X})"),
            )
        });
    }
    // Before Windows 10 1511 there is no IsWow64Process2 (and no ARM64):
    // a WOW64 process runs on x64.
    let mut wow64 = 0;
    // SAFETY: pseudo handle of the current process and a valid out pointer.
    if unsafe { IsWow64Process(GetCurrentProcess(), &mut wow64) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(if wow64 != 0 {
        Machine::X64
    } else {
        Machine::current_build()
    })
}

/// Fail unless this build matches the native architecture of Windows.
/// Every function that changes the installation calls this first.
pub fn check_architecture() -> Result<Machine, String> {
    let native =
        native_machine().map_err(|e| format!("cannot determine the Windows architecture: {e}"))?;
    match mismatch_message(Machine::current_build(), native) {
        Some(message) => Err(message),
        None => Ok(native),
    }
}

// -- Paths --------------------------------------------------------------------

/// `%SystemRoot%\System32` (never redirected: WOW64 installs are refused).
fn system_dir() -> Result<PathBuf, String> {
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: the buffer is writable for `buf.len()` characters.
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if n == 0 {
            return Err(format!(
                "cannot locate the Windows system directory: {}",
                io::Error::last_os_error()
            ));
        }
        if n < buf.len() {
            return Ok(PathBuf::from(OsString::from_wide(&buf[..n])));
        }
        // Too small: `n` is the required size including the terminator.
        buf.resize(n + 1, 0);
    }
}

/// `%ProgramFiles%\Rongta`, where the GUI, the tool and the OEM UI DLL are
/// installed. Resolved through the known-folder database.
pub fn install_dir() -> Result<PathBuf, String> {
    Ok(program_files_dir()?.join(INSTALL_DIR_NAME))
}

/// The copy of `rongta_mon.dll` in the admin-only [`install_dir`], placed
/// there by [`install_program_files`]. The GUI registers the monitor from
/// this path only. `rongta-tool install` and `monitor install` instead
/// register the copy next to the tool or the `--dll` path given, which must
/// therefore be in an administrator-only folder.
pub fn installed_monitor_dll() -> Result<PathBuf, String> {
    Ok(install_dir()?.join(MONITOR_DLL))
}

/// Folder of the running executable (where the release package was
/// unpacked, or the install folder when the GUI was started from there).
fn exe_dir() -> Result<PathBuf, String> {
    std::env::current_exe()
        .map_err(|e| format!("cannot locate the running program: {e}"))?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "cannot locate the folder of the running program".to_string())
}

/// Find a payload file shipped with the release: next to the running
/// program first, then in the install folder.
fn locate_payload(name: &str) -> Result<PathBuf, String> {
    let mut tried = Vec::new();
    for dir in [exe_dir(), install_dir()].into_iter().flatten() {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        tried.push(candidate.display().to_string());
    }
    Err(format!(
        "{name} is missing; it must be next to the program (looked at {})",
        tried.join(", ")
    ))
}

// -- Spooler enumeration --------------------------------------------------------

/// Buffer filled by an `Enum*` spooler function: an array of structures
/// followed by the strings they point to. Backed by `u64`s so that the
/// structures (which contain pointers) are correctly aligned.
struct EnumBuffer {
    buf: Vec<u64>,
    len: usize,
    count: usize,
}

impl EnumBuffer {
    /// Call `call(buffer, size, needed, returned)` until the buffer is large
    /// enough (entries may be added between calls).
    fn fill(mut call: impl FnMut(*mut u8, u32, &mut u32, &mut u32) -> i32) -> io::Result<Self> {
        let mut size = 0u32;
        for _ in 0..8 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let ptr = if size == 0 {
                null_mut()
            } else {
                buf.as_mut_ptr().cast::<u8>()
            };
            let (mut needed, mut returned) = (0u32, 0u32);
            if call(ptr, size, &mut needed, &mut returned) != 0 {
                let count = if size == 0 { 0 } else { returned as usize };
                return Ok(EnumBuffer {
                    buf,
                    len: size as usize,
                    count,
                });
            }
            let code = last_error();
            if code != ERROR_INSUFFICIENT_BUFFER || needed <= size {
                return Err(os_error(code));
            }
            size = needed;
        }
        Err(io::Error::other("the spooler list keeps growing"))
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: `len` bytes of the u64 buffer are initialized (len is at
        // most buf.len() * 8), and any byte pattern is a valid u8.
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<u8>(), self.len) }
    }

    /// The structures at the start of the buffer.
    ///
    /// # Safety
    ///
    /// `T` must be the structure type the spooler wrote for the level that
    /// was requested.
    unsafe fn entries<T>(&self) -> &[T] {
        let fits = self
            .count
            .checked_mul(std::mem::size_of::<T>())
            .is_some_and(|n| n <= self.len);
        if !fits || std::mem::align_of::<T>() > std::mem::align_of::<u64>() {
            return &[];
        }
        // SAFETY: the buffer is 8-byte aligned (checked against T above),
        // holds `count` initialized T written by the spooler (caller's
        // contract) and lives as long as `self`.
        unsafe { std::slice::from_raw_parts(self.buf.as_ptr().cast::<T>(), self.count) }
    }
}

/// True when the Rongta port monitor is registered with the spooler.
///
/// The monitor name is compared exactly (full length, case-sensitive) with
/// [`MONITOR_NAME`]; names are read only from inside the returned buffer.
pub fn monitor_registered() -> io::Result<bool> {
    let list = EnumBuffer::fill(|buf, size, needed, returned| {
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { EnumMonitorsW(null(), 2, buf, size, needed, returned) }
    })?;
    // SAFETY: level 2 fills MONITOR_INFO_2W structures.
    let monitors = unsafe { list.entries::<MONITOR_INFO_2W>() };
    Ok(monitors.iter().any(|monitor| {
        crate::wide::wide_in_buffer(list.bytes(), monitor.pName)
            .is_some_and(|name| wide_eq(&name, MONITOR_NAME))
    }))
}

/// True when the spooler lists `port` (compared case-insensitively), i.e. a
/// loaded port monitor reports it and a queue can be switched to it.
fn spooler_lists_port(port: &str) -> io::Result<bool> {
    let list = EnumBuffer::fill(|buf, size, needed, returned| {
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { EnumPortsW(null(), 1, buf, size, needed, returned) }
    })?;
    // SAFETY: level 1 fills PORT_INFO_1W structures.
    let ports = unsafe { list.entries::<PORT_INFO_1W>() };
    Ok(ports.iter().any(|p| {
        string_in_buffer(list.bytes(), p.pName).is_some_and(|name| name.eq_ignore_ascii_case(port))
    }))
}

/// One local print queue.
#[derive(Debug, Clone)]
struct LocalPrinter {
    name: String,
    /// Comma-separated port list.
    ports: String,
    driver: String,
}

impl LocalPrinter {
    fn info(&self) -> QueueInfo {
        QueueInfo {
            name: self.name.clone(),
            ports: self.ports.clone(),
            rongta: is_rongta_driver(&self.driver),
        }
    }
}

/// True for the driver names this crate installs.
fn is_rongta_driver(name: &str) -> bool {
    DRIVER_VARIANTS.iter().any(|v| v.name == name)
}

fn enum_local_printers() -> Result<Vec<LocalPrinter>, String> {
    let list = EnumBuffer::fill(|buf, size, needed, returned| {
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { EnumPrintersW(PRINTER_ENUM_LOCAL, null(), 2, buf, size, needed, returned) }
    })
    .map_err(|e| format!("cannot list the local printers: {e}"))?;
    // SAFETY: level 2 fills PRINTER_INFO_2W structures.
    let printers = unsafe { list.entries::<PRINTER_INFO_2W>() };
    let bytes = list.bytes();
    Ok(printers
        .iter()
        .filter_map(|p| {
            Some(LocalPrinter {
                name: string_in_buffer(bytes, p.pPrinterName)?,
                ports: string_in_buffer(bytes, p.pPortName).unwrap_or_default(),
                driver: string_in_buffer(bytes, p.pDriverName).unwrap_or_default(),
            })
        })
        .collect())
}

// -- Report -----------------------------------------------------------------------

/// Result of an installation run.
#[derive(Debug, Default, Clone)]
pub struct InstallReport {
    /// The port monitor is registered.
    pub monitor: bool,
    /// The Print Spooler must be restarted (or Windows rebooted) to load an
    /// updated port monitor.
    pub restart_required: bool,
    pub drivers: Vec<String>,
    /// Queues created or (already present for the printer's port) kept.
    pub queues: Vec<String>,
    /// Things that worked, but differently than one might expect.
    pub warnings: Vec<String>,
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
        for warning in &self.warnings {
            out.push_str(&format!("warning: {warning}\n"));
        }
        for error in &self.errors {
            out.push_str(&format!("error: {error}\n"));
        }
        if self.restart_required {
            out.push_str(
                "restart the Print Spooler service (or Windows) to load the updated port monitor\n",
            );
        }
        out
    }
}

// -- Port monitor --------------------------------------------------------------------

/// Outcome of [`install_monitor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorInstall {
    /// The DLL was installed and the monitor registered; it is active now.
    Registered,
    /// The monitor was already registered with an identical DLL.
    UpToDate,
    /// The DLL was updated while the spooler had the previous version
    /// loaded. Restart the Print Spooler service (or Windows) to load it.
    RestartRequired,
}

impl MonitorInstall {
    pub fn restart_required(self) -> bool {
        self == MonitorInstall::RestartRequired
    }
}

/// Copy the monitor DLL into System32 and register it with the spooler.
///
/// The DLL must be built for the native architecture. When the monitor is
/// already loaded, the old DLL is renamed aside (and deleted at the next
/// reboot) and [`MonitorInstall::RestartRequired`] is returned.
pub fn install_monitor(dll: &Path) -> Result<MonitorInstall, String> {
    let machine = check_architecture()?;
    let update = install_file(dll, &system_dir()?, MONITOR_DLL, Some(machine))?;
    let registered = monitor_registered()
        .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
    if registered {
        return Ok(if update.changed() {
            MonitorInstall::RestartRequired
        } else {
            MonitorInstall::UpToDate
        });
    }
    let mut name = to_wide(MONITOR_NAME);
    let mut environment = to_wide(machine.environment());
    let mut dll_name = to_wide(MONITOR_DLL);
    let info = MONITOR_INFO_2W {
        pName: name.as_mut_ptr(),
        pEnvironment: environment.as_mut_ptr(),
        pDLLName: dll_name.as_mut_ptr(),
    };
    // SAFETY: `info` and the strings it points to outlive the call.
    let ok = unsafe { AddMonitorW(null(), 2, (&info as *const MONITOR_INFO_2W).cast()) };
    if ok == 0 {
        let code = last_error();
        if code != ERROR_PRINT_MONITOR_ALREADY_INSTALLED {
            return Err(error_text("AddMonitor", code));
        }
        // Registered concurrently: the running copy is whatever was there.
        return Ok(if update.changed() {
            MonitorInstall::RestartRequired
        } else {
            MonitorInstall::UpToDate
        });
    }
    // A copy that was still mapped (renamed aside) keeps being used by the
    // spooler under the same module name until it restarts.
    Ok(if matches!(update, FileUpdate::ReplacedInUse { .. }) {
        MonitorInstall::RestartRequired
    } else {
        MonitorInstall::Registered
    })
}

/// Outcome of [`remove_monitor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRemoval {
    /// The monitor was registered (and is not any more).
    pub was_registered: bool,
    /// What happened to `System32\rongta_mon.dll`.
    pub dll: FileRemoval,
}

/// Unregister the port monitor and delete its DLL from System32.
///
/// Not being registered is not an error (the DLL is still cleaned up). The
/// spooler refuses while a print queue uses one of the monitor's ports;
/// remove the Rongta queues first.
pub fn remove_monitor() -> Result<MonitorRemoval, String> {
    check_architecture()?;
    let name = to_wide(MONITOR_NAME);
    // SAFETY: NUL-terminated monitor name; null server and environment.
    let ok = unsafe { DeleteMonitorW(null(), null(), name.as_ptr()) };
    let was_registered = if ok != 0 {
        true
    } else {
        match last_error() {
            ERROR_UNKNOWN_PRINT_MONITOR => false,
            ERROR_PRINT_MONITOR_IN_USE => {
                return Err(format!(
                    "the {MONITOR_NAME} is still used by print queues; remove the Rongta \
                     queues first, then remove the monitor"
                ))
            }
            code => return Err(error_text("DeleteMonitor", code)),
        }
    };
    let dll = crate::secure_fs::remove_file(&system_dir()?.join(MONITOR_DLL))?;
    Ok(MonitorRemoval {
        was_registered,
        dll,
    })
}

// -- Driver ------------------------------------------------------------------------------

fn all_unidrv_files_in(dir: &Path, machine: Machine) -> Result<(), String> {
    for name in UNIDRV_FILES {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("{} not found", path.display()));
        }
        check_binary(&path, machine)?;
    }
    Ok(())
}

/// Driver-store folder of the active `ntprint.inf` package.
fn ntprint_store_dir() -> Option<PathBuf> {
    let inf = to_wide("ntprint.inf");
    let mut buf = vec![0u16; 1024];
    let mut required = 0u32;
    // SAFETY: NUL-terminated INF name; the buffer is writable for its
    // length in characters.
    let ok = unsafe {
        SetupGetInfDriverStoreLocationW(
            inf.as_ptr(),
            null(),
            null(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            &mut required,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0)?;
    let inf_path = PathBuf::from(OsString::from_wide(&buf[..len]));
    inf_path.parent().map(Path::to_path_buf)
}

/// `ntprint.inf_<arch>_*` folders of the driver store, newest first.
fn scan_ntprint_store_dirs(system: &Path, machine: Machine) -> Vec<PathBuf> {
    let repository = system.join("DriverStore").join("FileRepository");
    let Ok(entries) = std::fs::read_dir(&repository) else {
        return Vec::new();
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| crate::arch::is_ntprint_store_dir(&e.file_name().to_string_lossy(), machine))
        .filter_map(|e| {
            let modified = e.metadata().ok()?.modified().ok()?;
            Some((modified, e.path()))
        })
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.0));
    dirs.into_iter().map(|(_, path)| path).collect()
}

/// `spool\drivers\<env>` of the local spooler.
fn printer_driver_dir(machine: Machine) -> Option<PathBuf> {
    let environment = to_wide(machine.environment());
    let mut buf = vec![0u16; 1024];
    let mut needed = 0u32;
    // SAFETY: the buffer is writable for the given size in bytes.
    let ok = unsafe {
        GetPrinterDriverDirectoryW(
            null(),
            environment.as_ptr(),
            1,
            buf.as_mut_ptr().cast(),
            (buf.len() * 2) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0)?;
    Some(PathBuf::from(OsString::from_wide(&buf[..len])))
}

/// Folder holding a consistent set of the inbox UniDrv files for `machine`.
fn locate_unidrv(machine: Machine) -> Result<PathBuf, String> {
    let system = system_dir()?;
    let arch_dir = machine.driver_store_subdir();
    let mut candidates = Vec::new();
    if let Some(dir) = ntprint_store_dir() {
        candidates.push(dir.join(arch_dir));
    }
    candidates.extend(
        scan_ntprint_store_dirs(&system, machine)
            .into_iter()
            .map(|dir| dir.join(arch_dir)),
    );
    if let Some(dir) = printer_driver_dir(machine) {
        candidates.push(dir.join("3"));
    }
    candidates.push(system);

    let mut reasons = Vec::new();
    for dir in candidates {
        match all_unidrv_files_in(&dir, machine) {
            Ok(()) => return Ok(dir),
            Err(reason) => reasons.push(reason),
        }
    }
    Err(format!(
        "cannot find the Windows UniDrv driver files ({}): {}",
        UNIDRV_FILES.join(", "),
        reasons.join("; ")
    ))
}

/// Drivers installed by [`install_drivers`].
#[derive(Debug, Default, Clone)]
pub struct DriverInstall {
    pub drivers: Vec<String>,
    pub warnings: Vec<String>,
}

fn install_driver(
    variant: &DriverVariant,
    dir: &Path,
    gpd_name: &str,
    ini_name: &str,
    machine: Machine,
) -> Result<(), String> {
    let mut name = to_wide(variant.name);
    let mut environment = to_wide(machine.environment());
    let mut driver_path = path_wide(&dir.join("UNIDRV.DLL"));
    let mut data_file = path_wide(&dir.join(gpd_name));
    let mut config_file = path_wide(&dir.join("UNIDRVUI.DLL"));
    let mut monitor = to_wide(MONITOR_NAME);
    let mut datatype = to_wide("RAW");
    let mut dependent = multi_sz(&[
        "UNIDRV.DLL".to_string(),
        "UNIDRVUI.DLL".to_string(),
        "UNIRES.DLL".to_string(),
        gpd_name.to_string(),
        ini_name.to_string(),
        OEM_UI_DLL.to_string(),
    ]);
    let info = DRIVER_INFO_3W {
        cVersion: 3,
        pName: name.as_mut_ptr(),
        pEnvironment: environment.as_mut_ptr(),
        pDriverPath: driver_path.as_mut_ptr(),
        pDataFile: data_file.as_mut_ptr(),
        pConfigFile: config_file.as_mut_ptr(),
        pHelpFile: null_mut(),
        pDependentFiles: dependent.as_mut_ptr(),
        pMonitorName: monitor.as_mut_ptr(),
        pDefaultDataType: datatype.as_mut_ptr(),
    };
    let add = |flags: u32| {
        // SAFETY: `info` and the strings it points to outlive the call.
        let ok = unsafe {
            AddPrinterDriverExW(null(), 3, (&info as *const DRIVER_INFO_3W).cast(), flags)
        };
        if ok == 0 {
            Err(last_error())
        } else {
            Ok(())
        }
    };
    match add(APD_COPY_ALL_FILES) {
        Ok(()) => Ok(()),
        Err(ERROR_PRINTER_DRIVER_ALREADY_INSTALLED) => match add(APD_COPY_NEW_FILES) {
            // Already installed and nothing newer to copy: up to date.
            Ok(()) | Err(ERROR_PRINTER_DRIVER_ALREADY_INSTALLED) => Ok(()),
            Err(code) => Err(error_text(
                &format!("updating the files of driver {}", variant.name),
                code,
            )),
        },
        Err(code) => Err(error_text(
            &format!("AddPrinterDriverEx({})", variant.name),
            code,
        )),
    }
}

/// Stage the driver files and register every driver variant.
pub fn install_drivers() -> Result<DriverInstall, String> {
    let machine = check_architecture()?;
    let unidrv = locate_unidrv(machine)?;
    let ui_dll = locate_payload(OEM_UI_DLL)?;
    check_binary(&ui_dll, machine)?;

    let base = install_dir()?;
    ensure_secure_dir(&base)?;
    let staging = base.join(format!("staging-{}", unique_suffix()));
    create_secure_dir(&staging).map_err(|e| format!("cannot create {}: {e}", staging.display()))?;

    let result = stage_and_install(&staging, &unidrv, &ui_dll, machine);
    let mut install = result?;
    // The spooler has copied everything it needs into its driver directory.
    if let Err(e) = std::fs::remove_dir_all(&staging) {
        install.warnings.push(format!(
            "cannot delete the staging folder {}: {e}",
            staging.display()
        ));
    }
    Ok(install)
}

fn stage_and_install(
    staging: &Path,
    unidrv: &Path,
    ui_dll: &Path,
    machine: Machine,
) -> Result<DriverInstall, String> {
    let stage = || -> Result<(), String> {
        for name in UNIDRV_FILES {
            install_file(&unidrv.join(name), staging, name, Some(machine))?;
        }
        install_file(ui_dll, staging, OEM_UI_DLL, Some(machine))?;
        Ok(())
    };
    let outcome = stage().and_then(|()| {
        let mut install = DriverInstall::default();
        for variant in DRIVER_VARIANTS {
            let config = GpdConfig::for_variant(variant);
            let (gpd_name, ini_name) = (config.file_name(), config.ini_file_name());
            let gpd_path = staging.join(&gpd_name);
            std::fs::write(&gpd_path, generate_gpd(&config))
                .map_err(|e| format!("cannot write {}: {e}", gpd_path.display()))?;
            let ini_path = staging.join(&ini_name);
            std::fs::write(&ini_path, generate_ini())
                .map_err(|e| format!("cannot write {}: {e}", ini_path.display()))?;
            install_driver(variant, staging, &gpd_name, &ini_name, machine)?;
            install.drivers.push(variant.name.to_string());
        }
        Ok(install)
    });
    outcome.map_err(|error| match std::fs::remove_dir_all(staging) {
        Ok(()) => error,
        Err(e) => format!(
            "{error} (also could not delete the staging folder {}: {e})",
            staging.display()
        ),
    })
}

// -- Program files ---------------------------------------------------------------------

/// Copy the GUI, the OEM UI DLL, the monitor DLL and the tool into
/// `%ProgramFiles%\Rongta` and record the GUI's path (`ToolPath`, kept for
/// compatibility; the OEM property page does not read it). Files are taken
/// from the folder of the running program; a file that is already the
/// installed copy (the GUI started from the install folder) is left alone.
/// A file in use is renamed aside to `<name>.<pid>-<ns>.old` (deleted at
/// reboot when that can be scheduled) and the running program keeps the old
/// version until it is restarted.
pub fn install_program_files(report: &mut InstallReport) {
    let result = (|| -> Result<(), String> {
        let machine = check_architecture()?;
        let source_dir = exe_dir()?;
        let target_dir = install_dir()?;
        ensure_secure_dir(&target_dir)?;
        let mut gui_installed = false;
        for (name, required) in [
            (GUI_EXE, true),
            (OEM_UI_DLL, true),
            (MONITOR_DLL, false),
            (TOOL_EXE, false),
        ] {
            let source = source_dir.join(name);
            if !source.is_file() {
                // Not shipped next to the running program: an already
                // installed copy is still usable.
                let installed = target_dir.join(name).is_file();
                gui_installed |= name == GUI_EXE && installed;
                if required && !installed {
                    report
                        .errors
                        .push(format!("{} is missing", source.display()));
                }
                continue;
            }
            match install_file(&source, &target_dir, name, Some(machine)) {
                Ok(FileUpdate::ReplacedInUse {
                    aside,
                    delete_scheduled,
                }) => {
                    gui_installed |= name == GUI_EXE;
                    report.warnings.push(format!(
                        "{name} was in use; the old copy {} {}",
                        aside.display(),
                        if delete_scheduled {
                            "will be deleted at the next reboot"
                        } else {
                            "could not be scheduled for deletion"
                        }
                    ));
                }
                Ok(_) => gui_installed |= name == GUI_EXE,
                Err(e) => report.errors.push(e),
            }
        }
        if gui_installed {
            let gui = target_dir.join(GUI_EXE);
            if !registry::save_global("ToolPath", &gui.to_string_lossy()) {
                report.errors.push(format!(
                    "cannot record {} as ToolPath in the registry",
                    gui.display()
                ));
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        report.errors.push(e);
    }
}

// -- Queues --------------------------------------------------------------------------------

/// Result of [`create_queue`].
#[derive(Debug, Clone, Default)]
pub struct QueueResult {
    /// Name of the queue for the printer.
    pub name: String,
    /// True when a new queue was created; false when a Rongta queue already
    /// used the printer's port and was kept.
    pub created: bool,
    /// Non-fatal problems (for example settings that could not be stored).
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

/// Register the printer's port and make sure a Windows print queue uses it.
///
/// Idempotent: when a queue with one of our drivers already prints to the
/// port, it is kept and no second queue is created. A queue that prints to
/// the port an earlier version gave this printer is moved to the new port
/// (keeping the old port's stored settings), and the old port is removed
/// when no other queue uses it.
///
/// The move waits while the spooler cannot use the new port yet:
/// `monitor_restart_pending` (an updated monitor DLL is not loaded yet), or
/// the running monitor does not report the port. The queue then stays on
/// its old port, which the new monitor still resolves, nothing is changed,
/// and a warning asks to run the installation again after the spooler
/// restart.
pub fn create_queue(
    printer: &UsbPrinter,
    settings: &PrinterSettings,
    monitor_restart_pending: bool,
) -> Result<QueueResult, String> {
    check_architecture()?;
    let port = printer.port_name.as_str();
    if !rongta_monreg::is_valid_port_name(port) {
        return Err(format!("invalid port name {port:?}"));
    }
    let mut result = QueueResult::default();
    let existing = enum_local_printers()?;
    let infos: Vec<QueueInfo> = existing.iter().map(LocalPrinter::info).collect();
    let mut plan = plan_queue(&infos, printer);
    if matches!(plan, QueuePlan::Migrate { .. }) {
        let usable = !monitor_restart_pending
            && spooler_lists_port(port).unwrap_or_else(|e| {
                result
                    .warnings
                    .push(format!("cannot list the spooler's ports: {e}"));
                false
            });
        plan = plan.migrate_when(usable);
    }
    if let QueuePlan::MigrateLater { queue, old_port } = plan {
        result
            .warnings
            .push(migrate_later_message(&queue, &old_port, port));
        result.name = queue;
        return Ok(result);
    }

    // Values an administrator set on the old port's property page win over
    // the caller's, as they would have for the old port.
    let mut settings = settings.clone();
    if let QueuePlan::Migrate { old_port, .. } = &plan {
        for (id, text) in registry::list_settings(old_port) {
            if let Ok(value) = rongta_settings::parse_value(&id, &text) {
                let _ = settings.set(&id, value);
            }
        }
    }

    // Make the port visible to the spooler even when the printer is unplugged.
    let config = PortConfig {
        identity: Some(printer.id.to_string()),
        device_path: Some(printer.path.clone()),
        timeout_ms: Some(rongta_monreg::DEFAULT_TIMEOUT_MS),
    };
    registry::try_save_port(port, &config)
        .map_err(|e| format!("cannot store port {port} in the registry: {e}"))?;
    if let Err(e) = registry::purge_secrets(port) {
        result
            .errors
            .push(format!("cannot remove stored secrets of port {port}: {e}"));
    }
    for (key, value) in port_settings(&settings) {
        if let Err(e) = registry::try_save_setting(port, &key, &value) {
            result
                .errors
                .push(format!("cannot store setting {key} for port {port}: {e}"));
        }
    }

    match plan {
        QueuePlan::Keep { queue } => {
            result
                .warnings
                .push(format!("queue {queue} already prints to {port}; kept it"));
            result.name = queue;
            return Ok(result);
        }
        QueuePlan::Migrate {
            queue,
            old_port,
            ports,
            old_port_unused,
        } => {
            match set_queue_ports(&queue, &ports) {
                Ok(()) => {}
                Err(SetPortsError::UnknownPort) => {
                    // The spooler stopped listing the port since we looked.
                    result
                        .warnings
                        .push(migrate_later_message(&queue, &old_port, port));
                    result.name = queue;
                    return Ok(result);
                }
                Err(SetPortsError::Other(e)) => return Err(e),
            }
            result.warnings.push(format!(
                "moved queue {queue} from {old_port} (named by an earlier version) to {port}"
            ));
            if old_port_unused {
                if let Err(e) = registry::delete_port(&old_port) {
                    if e.kind() != io::ErrorKind::NotFound {
                        result
                            .warnings
                            .push(format!("cannot remove the old port {old_port}: {e}"));
                    }
                }
            }
            result.name = queue;
            return Ok(result);
        }
        // Returned before anything was written (above); kept for
        // exhaustiveness.
        QueuePlan::MigrateLater { queue, old_port } => {
            result
                .warnings
                .push(migrate_later_message(&queue, &old_port, port));
            result.name = queue;
            return Ok(result);
        }
        QueuePlan::Create => {}
    }

    let names: Vec<String> = existing.into_iter().map(|q| q.name).collect();
    let name = unique_queue_name(&queue_name(printer), &names);
    let variant = DriverVariant::for_model(&model_for_printer(printer));
    let mut name_w = to_wide(&name);
    let mut port_w = to_wide(port);
    let mut driver_w = to_wide(variant.name);
    let mut processor_w = to_wide("WinPrint");
    let mut datatype_w = to_wide("RAW");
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
    // SAFETY: `info` and the strings it points to outlive the call.
    let handle = unsafe { AddPrinterW(null(), 2, (&info as *const PRINTER_INFO_2W).cast()) };
    if handle.is_null() {
        return Err(error_text(&format!("AddPrinter({name})"), last_error()));
    }
    // SAFETY: `handle` was returned by AddPrinterW and is closed once.
    if unsafe { ClosePrinter(PRINTER_HANDLE { Value: handle }) } == 0 {
        result
            .warnings
            .push(error_text(&format!("ClosePrinter({name})"), last_error()));
    }
    result.name = name;
    result.created = true;
    Ok(result)
}

/// Open a local queue with full access, closed on drop.
struct QueueHandle(PRINTER_HANDLE);

impl QueueHandle {
    fn open(name: &str) -> Result<Self, String> {
        let name_w = to_wide(name);
        let defaults = PRINTER_DEFAULTSW {
            pDatatype: null_mut(),
            pDevMode: null_mut(),
            DesiredAccess: PRINTER_ALL_ACCESS,
        };
        let mut handle = PRINTER_HANDLE::default();
        // SAFETY: NUL-terminated name and valid out/in pointers.
        if unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, &defaults) } == 0 {
            return Err(error_text(&format!("OpenPrinter({name})"), last_error()));
        }
        Ok(QueueHandle(handle))
    }
}

impl Drop for QueueHandle {
    fn drop(&mut self) {
        // SAFETY: opened by OpenPrinterW and closed exactly once.
        unsafe { ClosePrinter(self.0) };
    }
}

fn migrate_later_message(queue: &str, old_port: &str, port: &str) -> String {
    format!(
        "queue {queue} still prints to {old_port} (named by an earlier version), which keeps \
         working; the running port monitor does not provide {port} yet, so restart the Print \
         Spooler and run the installation again to move the queue"
    )
}

/// Why [`set_queue_ports`] failed.
enum SetPortsError {
    /// The spooler does not know one of the ports.
    UnknownPort,
    Other(String),
}

/// Set the port list of a queue (`SetPrinter` level 5), keeping its
/// attributes and timeouts.
fn set_queue_ports(name: &str, ports: &str) -> Result<(), SetPortsError> {
    let queue = QueueHandle::open(name).map_err(SetPortsError::Other)?;
    let current = EnumBuffer::fill(|buf, size, needed, returned| {
        *returned = 1;
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { GetPrinterW(queue.0, 5, buf, size, needed) }
    })
    .map_err(|e| SetPortsError::Other(format!("cannot read queue {name}: {e}")))?;
    // SAFETY: level 5 fills one PRINTER_INFO_5W.
    let Some(info) = (unsafe { current.entries::<PRINTER_INFO_5W>() })
        .first()
        .copied()
    else {
        return Err(SetPortsError::Other(format!("cannot read queue {name}")));
    };
    let mut ports_w = to_wide(ports);
    let updated = PRINTER_INFO_5W {
        pPortName: ports_w.as_mut_ptr(),
        ..info
    };
    // SAFETY: open handle with PRINTER_ALL_ACCESS; `updated` points into
    // `current` (printer name) and `ports_w`, both alive for the call.
    let ok = unsafe { SetPrinterW(queue.0, 5, (&updated as *const PRINTER_INFO_5W).cast(), 0) };
    if ok == 0 {
        let code = last_error();
        if code == ERROR_UNKNOWN_PORT {
            return Err(SetPortsError::UnknownPort);
        }
        return Err(SetPortsError::Other(error_text(
            &format!("SetPrinter({name})"),
            code,
        )));
    }
    Ok(())
}

/// Names of the local queues (with any driver) that print to `port`.
pub fn queues_using_port(port: &str) -> Result<Vec<String>, String> {
    Ok(enum_local_printers()?
        .iter()
        .map(LocalPrinter::info)
        .filter(|q| q.uses_port(port))
        .map(|q| q.name)
        .collect())
}

/// Names of queues that use one of our drivers.
pub fn list_queues() -> Result<Vec<String>, String> {
    Ok(enum_local_printers()?
        .into_iter()
        .filter(|q| is_rongta_driver(&q.driver))
        .map(|q| q.name)
        .collect())
}

/// Delete one queue.
pub fn remove_queue(name: &str) -> Result<(), String> {
    let name_w = to_wide(name);
    let defaults = PRINTER_DEFAULTSW {
        pDatatype: null_mut(),
        pDevMode: null_mut(),
        // DeletePrinter needs DELETE access, which PRINTER_ALL_ACCESS includes.
        DesiredAccess: PRINTER_ALL_ACCESS,
    };
    let mut handle = PRINTER_HANDLE::default();
    // SAFETY: NUL-terminated name and valid out/in pointers.
    if unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, &defaults) } == 0 {
        return Err(error_text(&format!("OpenPrinter({name})"), last_error()));
    }
    // SAFETY: `handle` is an open printer handle.
    let deleted = unsafe { DeletePrinter(handle) } != 0;
    // Read the error before ClosePrinter can overwrite it.
    let delete_error = last_error();
    // SAFETY: `handle` is open and closed exactly once.
    let closed = unsafe { ClosePrinter(handle) } != 0;
    let close_error = last_error();
    if !deleted {
        return Err(error_text(&format!("DeletePrinter({name})"), delete_error));
    }
    if !closed {
        return Err(format!(
            "queue {name} was deleted, but {}",
            error_text("ClosePrinter", close_error)
        ));
    }
    Ok(())
}

/// Delete every Rongta queue. Every queue is attempted; when some fail, the
/// error lists both the removed and the failed ones.
pub fn remove_all_queues() -> Result<Vec<String>, String> {
    let mut removed = Vec::new();
    let mut failed = Vec::new();
    for queue in list_queues()? {
        match remove_queue(&queue) {
            Ok(()) => removed.push(queue),
            Err(e) => failed.push(e),
        }
    }
    if failed.is_empty() {
        Ok(removed)
    } else {
        Err(format!(
            "removed {} queue(s){}{}; failed: {}",
            removed.len(),
            if removed.is_empty() { "" } else { ": " },
            removed.join(", "),
            failed.join("; ")
        ))
    }
}

// -- Everything ----------------------------------------------------------------------------

/// Install the program files, the monitor, all driver variants and one
/// queue per printer.
///
/// `monitor_dll`: the monitor DLL to install, or `None` to require an
/// already registered monitor.
pub fn install_all(
    monitor_dll: Option<&Path>,
    printers: &[UsbPrinter],
    settings_for: impl Fn(&UsbPrinter) -> PrinterSettings,
) -> InstallReport {
    let mut report = InstallReport::default();
    if let Err(e) = check_architecture() {
        report.errors.push(e);
        return report;
    }
    if cfg!(target_env = "gnu") {
        report.warnings.push(
            "this is a development build (windows-gnu): it loads some DLLs from its own folder \
             before any check, so only run it elevated from a folder that only administrators \
             can modify; release builds are not affected"
                .into(),
        );
    }
    install_program_files(&mut report);
    match monitor_dll {
        Some(dll) => match install_monitor(dll) {
            Ok(outcome) => {
                report.monitor = true;
                report.restart_required |= outcome.restart_required();
            }
            Err(e) => report.errors.push(e),
        },
        None => match monitor_registered() {
            Ok(true) => report.monitor = true,
            Ok(false) => report
                .errors
                .push("the Rongta port monitor is not installed".into()),
            Err(e) => report
                .errors
                .push(format!("cannot list the registered port monitors: {e}")),
        },
    }
    match install_drivers() {
        Ok(install) => {
            report.drivers = install.drivers;
            report.warnings.extend(install.warnings);
        }
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    }
    // Older versions stored the Wi-Fi key in the port registry key.
    if let Err(e) = registry::purge_all_secrets() {
        report.errors.push(format!(
            "cannot remove stored secrets from the registry: {e}"
        ));
    }
    for printer in printers {
        match create_queue(printer, &settings_for(printer), report.restart_required) {
            Ok(queue) => {
                report.queues.push(queue.name);
                report.errors.extend(queue.errors);
                report.warnings.extend(queue.warnings);
            }
            Err(e) => report.errors.push(e),
        }
    }
    report
}
