//! Windows driver and queue installation, and removal of the port monitor of
//! earlier versions.
//!
//! Everything here runs elevated and refuses to run when the installer's
//! architecture differs from the native one (a 32-bit installer on 64-bit
//! Windows would write to `SysWOW64` and register drivers for an
//! environment the spooler cannot use).
//!
//! # Files
//!
//! * `%SystemRoot%\System32\rongta_mon.dll`: the port monitor of earlier
//!   versions. This version registers no port monitor. `wrongta-tool monitor
//!   uninstall` removes an old registration and this file.
//! * `%ProgramFiles%\Wrongta`: `wrongta-gui.exe` (started by the OEM property
//!   page, which finds it through the known-folder API), `wrongta_ui.dll`
//!   and `wrongta-tool.exe`. The folder gets a protected
//!   DACL: only Administrators and SYSTEM can write to it.
//! * Driver files are handed to the spooler with `AddPrinterDriverW` and
//!   bare names from the spooler's driver directory (`spool\drivers\<env>`;
//!   measured on Windows 11 26H2, where full paths to any other folder fail
//!   with 3019, and `AddPrinterDriverExW` with `APD_COPY_NEW_FILES` copied
//!   another vendor's older UniDrv files over the shared version-3 copies, so
//!   that call is not used). Our own files have unique `WRONGTA_` names and
//!   are written there with fail-if-exists; only files this run wrote, still
//!   unchanged, are deleted afterwards. A file another driver or vendor put
//!   there is never overwritten, moved or deleted, and its bare name is never
//!   passed: such a UniDrv name is passed as the full path of the verified
//!   Microsoft copy in the version-3 folder instead. Every UniDrv file passed
//!   is verified as signed by Microsoft (signer "Microsoft Windows" with a
//!   chain to a Microsoft root, catalog or embedded) at the exact path the
//!   spooler reads, and the driver folders must be writable only by SYSTEM,
//!   Administrators, TrustedInstaller and the spooler.
//! * Before the add, the version-3 files the driver names are copied into
//!   `%ProgramFiles%\Wrongta\driver-backup-<pid>-<nanoseconds>` (admin-only).
//!   After the add the driver is read back and checked; if it fails, or a
//!   shared version-3 file changed, the driver is deleted again and the
//!   changed files are restored (with the spooler stopped if they are in
//!   use). The backup is kept on failure and deleted on success. The installer
//!   never replaces an existing driver. It keeps the one this version or an
//!   earlier published version installed and stops at any other, see
//!   [`crate::installed`].
//! * The OEM UI plug-in `wrongta_ui.dll` is not part of the driver by
//!   default ([`DriverAddOptions::include_ui_plugin`]).
//!
//! # UniDrv core files
//!
//! `UNIDRV.DLL`, `UNIDRVUI.DLL` and `UNIRES.DLL` are not in `System32` on
//! current Windows; they ship in the inbox `ntprint.inf` driver package.
//! Each is taken from the spooler's version-3 folder
//! (`spool\drivers\<env>\3`) when the copy there is verified as
//! Microsoft's, otherwise the verified Microsoft copy with the highest file
//! version from the driver-store folders of `ntprint.inf` (as reported by
//! `SetupGetInfDriverStoreLocationW`, or found by scanning
//! `DriverStore\FileRepository`) or `System32` (older Windows). A
//! package-aware install (an INF with `Include=ntprint.inf` /
//! `Needs=UNIDRV.OEM`) would let the spooler resolve them itself, but it
//! requires a signed catalog (Authenticode with a certificate the machine
//! trusts, or Microsoft/WHQL signing for Windows Update), which this project
//! does not ship; neither variant has been tested. The non-package install
//! used here (`AddPrinterDriverW`, `DRIVER_INFO_3`, files in the spooler's
//! driver directory) needs no signature of ours, which is why code signing
//! is optional. Its costs: the driver cannot
//! be distributed through Windows Update and Point and Print cannot install
//! it as a package. (Point and Print needs an administrator for any driver
//! under the default `RestrictDriverInstallationToAdministrators=1`, and
//! Windows Protected Print Mode excludes every third-party driver.)

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::SetupGetInfDriverStoreLocationW;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_DEPENDENT_SERVICES_RUNNING, ERROR_INSUFFICIENT_BUFFER,
    ERROR_PRINT_MONITOR_IN_USE, ERROR_SERVICE_NOT_ACTIVE, ERROR_SERVICE_REQUEST_TIMEOUT,
    ERROR_SHARING_VIOLATION,
    ERROR_UNKNOWN_PRINT_MONITOR, HANDLE,
};
use windows_sys::Win32::Graphics::Printing::{
    AddPrinterDriverW, AddPrinterW, ClosePrinter, DeleteMonitorW,
    DeletePrinter, DeletePrinterDriverExW, EnumMonitorsW, EnumPortsW, EnumPrinterDriversW, EnumPrintersW,
    GetPrinterDriverDirectoryW, GetPrinterW, OpenPrinterW, SetPrinterW,
    DPD_DELETE_SPECIFIC_VERSION, DPD_DELETE_UNUSED_FILES, DRIVER_INFO_3W, MONITOR_INFO_2W, PORT_INFO_1W,
    PRINTER_ALL_ACCESS, PRINTER_DEFAULTSW,
    PRINTER_ENUM_LOCAL, PRINTER_HANDLE, PRINTER_INFO_2W, PRINTER_INFO_5W,
};
use windows_sys::Win32::Security::Cryptography::Catalog::{
    CryptCATAdminAcquireContext2, CryptCATAdminCalcHashFromFileHandle2,
    CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
    CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, CATALOG_INFO,
};
use windows_sys::Win32::Security::Cryptography::{
    szOID_COMMON_NAME, CertGetNameStringW, CertVerifyCertificateChainPolicy,
    CERT_CHAIN_POLICY_MICROSOFT_ROOT, CERT_CHAIN_POLICY_PARA, CERT_CHAIN_POLICY_STATUS,
    CERT_NAME_ATTR_TYPE,
};
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    StartServiceW, SC_HANDLE, SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS,
    SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS, SERVICE_STOP, SERVICE_STOPPED,
};
use windows_sys::Win32::Security::WinTrust::{
    WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_CATALOG_INFO, WINTRUST_DATA, WINTRUST_FILE_INFO,
    WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE, WTD_REVOCATION_CHECK_NONE,
    WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_READ,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, IsWow64Process};

use rongta_monreg::registry;
use rongta_usb::UsbPrinter;

use crate::arch::{check_pe_machine, mismatch_message, Machine};
use crate::driver_files::{
    after_add_problems, compare_after_add, decide_placement, deleted_with_driver,
    driver_differences, driver_file_names, driver_name_matches, FileNow,
    driver_settings_problems, dedupe_paths_ignore_case, Difference, DifferenceKind,
    DriverRegistration, failures_text, hash_prefix,
    placement_text, render_check_report, run_plan, signature_text, version_text, CheckLine,
    PlanApply, RunOutcome, microsoft_root_verdict, files_to_verify, hex_upper, version3_precheck,
    Version3State,
    is_bare_file_name, is_in_folder, is_microsoft_signer, pe_file_version, pick_highest_version,
    sha256, signer_text, DriverFileNames, FileKind, Found, Placement, RegisteredFile,
    UniDrvHashes, MICROSOFT_SIGNER, UNIDRV_FILES,
};
use crate::gpd::{generate_gpd, generate_ini, GpdConfig, OEM_UI_DLL};
use crate::installed::{after_add_warning, review_driver, unidrv_repair, OwnFiles};
use crate::published::PUBLISHED_GPDS;
use crate::models::{
    model_for_printer, queue_name, unique_queue_name, unsupported_model, variants_for,
    DriverVariant, DRIVER_VARIANTS,
};
use crate::installer_lock::InstallerLock;
use crate::serials::{explain_with_flag, SerialCheck, SerialFlag};
use crate::queues::{
    check_queue_move, delete_refused_by_jobs, is_pending_deletion, is_redirected_queue,
    kept_queue_driver_warning, plan_usb_queue, unknown_model_warning, unmatched_usb_queues,
    PendingQueue, QueueInfo, QueuePlan, QueueRemovals,
};
use crate::spooler::{self, Service, State};
use crate::secure_fs::{
    check_spooler_object, create_secure_dir, ensure_secure_dir, install_payload, open_payload,
    open_dir_no_follow, path_wide, replace_with_bytes, spooler_sids, ReplaceError,
    program_files_dir, unique_suffix, FileUpdate,
};
use crate::wide::{multi_sz, string_in_buffer, to_wide, wide_eq};

pub use crate::driver_files::{DriverAddOptions, DEFAULT_DRIVER_ADD};
pub use crate::report::{InstallOptions, InstallReport};
pub use crate::installed::{DriverOrigin, DriverReview, DriverState, InstalledDriver};
pub use crate::secure_fs::FileRemoval;

/// Name under which the port monitor is registered with the spooler, and
/// file name of the port monitor DLL inside the system directory.
pub use rongta_monreg::{MONITOR_DLL, MONITOR_NAME};

/// File name of the GUI, started by the OEM property page.
pub const GUI_EXE: &str = "wrongta-gui.exe";
/// File name of the command-line tool.
pub const TOOL_EXE: &str = "wrongta-tool.exe";
/// Name of the installation folder below `%ProgramFiles%`.
pub const INSTALL_DIR_NAME: &str = "Wrongta";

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

/// `%ProgramFiles%\Wrongta`, where the GUI, the tool and the OEM UI DLL are
/// installed. Resolved through the known-folder database.
pub fn install_dir() -> Result<PathBuf, String> {
    Ok(program_files_dir()?.join(INSTALL_DIR_NAME))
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
            let words = (size as usize).div_ceil(8);
            let mut buf = Vec::new();
            buf.try_reserve_exact(words)
                .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
            buf.resize(words, 0u64);
            let ptr = if size == 0 {
                null_mut()
            } else {
                buf.as_mut_ptr().cast::<u8>()
            };
            let (mut needed, mut returned) = (0u32, 0u32);
            if call(ptr, size, &mut needed, &mut returned) != 0 {
                // The spooler packs strings at the end of the supplied buffer,
                // so they can lie beyond `needed` when the list shrinks.
                // A size query holds no entries even if the caller sets `returned`.
                return Ok(EnumBuffer {
                    buf,
                    len: size as usize,
                    count: if size == 0 { 0 } else { returned as usize },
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

/// DLL registered with the spooler under [`MONITOR_NAME`], or `None` when no
/// monitor of that name is registered.
///
/// The vendor's own driver registers a monitor with the same name and a
/// different DLL, so the name alone does not mean this project's monitor is
/// installed (see [`monitor_registered`]). The monitor name is compared
/// exactly (full length, case-sensitive); names are read only from inside
/// the returned buffer. An unreadable DLL name is returned as empty.
pub fn registered_monitor_dll() -> io::Result<Option<String>> {
    let list = EnumBuffer::fill(|buf, size, needed, returned| {
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { EnumMonitorsW(null(), 2, buf, size, needed, returned) }
    })?;
    // SAFETY: level 2 fills MONITOR_INFO_2W structures.
    let monitors = unsafe { list.entries::<MONITOR_INFO_2W>() };
    Ok(monitors
        .iter()
        .find(|monitor| {
            crate::wide::wide_in_buffer(list.bytes(), monitor.pName)
                .is_some_and(|name| wide_eq(&name, MONITOR_NAME))
        })
        .map(|monitor| string_in_buffer(list.bytes(), monitor.pDLLName).unwrap_or_default()))
}

/// True when `dll`, as the spooler reports it (a file name or a path), names
/// [`MONITOR_DLL`]. Only the file name is compared, case-insensitively.
fn is_own_monitor_dll(dll: &str) -> bool {
    rongta_monreg::is_own_monitor_dll(dll)
}

/// True when this project's port monitor is registered with the spooler:
/// the name is [`MONITOR_NAME`] and the DLL is [`MONITOR_DLL`].
pub fn monitor_registered() -> io::Result<bool> {
    Ok(registered_monitor_dll()?.is_some_and(|dll| is_own_monitor_dll(&dll)))
}

/// Check whether the spooler lists the printer's Windows USB port.
/// Port names are compared without regard to case.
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
    /// `PRINTER_STATUS_*` flags.
    status: u32,
    /// `PRINTER_ATTRIBUTE_*` flags.
    attributes: u32,
    /// Number of print jobs.
    jobs: u32,
}

impl LocalPrinter {
    fn info(&self) -> QueueInfo {
        QueueInfo {
            name: self.name.clone(),
            ports: self.ports.clone(),
            rongta: is_rongta_driver(&self.driver),
        }
    }

    /// This queue as one that Windows is deleting.
    fn pending(&self) -> PendingQueue {
        PendingQueue {
            name: self.name.clone(),
            jobs: self.jobs,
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
                status: p.Status,
                attributes: p.Attributes,
                jobs: p.cJobs,
            })
        })
        .collect())
}

// -- Port monitor --------------------------------------------------------------------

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
    let _lock = InstallerLock::acquire()?;
    // The vendor's monitor has the same name: never unregister it, only
    // clean up this project's DLL.
    let registered = registered_monitor_dll()
        .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
    if let Some(other) = registered.filter(|dll| !is_own_monitor_dll(dll)) {
        let dll = crate::secure_fs::remove_file(&system_dir()?.join(MONITOR_DLL))?;
        return Err(format!(
            "not removing the port monitor \"{MONITOR_NAME}\": it is registered with \
             \"{other}\", the vendor's monitor, not with {MONITOR_DLL} ({MONITOR_DLL} in \
             System32: {dll:?})"
        ));
    }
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

/// `spool\drivers\<env>` of the local spooler (for example
/// `C:\Windows\System32\spool\drivers\x64`, not its `3` sub folder).
fn printer_driver_dir(machine: Machine) -> Result<PathBuf, String> {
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
        return Err(error_text("GetPrinterDriverDirectory", last_error()));
    }
    let len = buf
        .iter()
        .position(|&c| c == 0)
        .filter(|&len| len > 0)
        .ok_or("GetPrinterDriverDirectory returned no folder")?;
    let dir = PathBuf::from(OsString::from_wide(&buf[..len]));
    if !dir.is_absolute() {
        return Err(format!(
            "GetPrinterDriverDirectory returned {}, not a full path",
            dir.display()
        ));
    }
    Ok(dir)
}

/// [`install_drivers_with`] reports which drivers it added or kept.
#[derive(Debug, Default, Clone)]
pub struct DriverInstall {
    pub drivers: Vec<String>,
    pub kept_drivers: Vec<String>,
    pub warnings: Vec<String>,
}

/// A driver step that may have stopped halfway: what it did, and why it
/// stopped.
#[derive(Default)]
struct DriverOutcome {
    done: DriverInstall,
    error: Option<String>,
    /// See [`InstallReport::driver_refused`].
    refused: bool,
}

/// `ERROR_PRINTER_DRIVER_DOWNLOAD_NEEDED`. The spooler returns it when its
/// driver signature check refuses the files (PrintService/Admin event 869,
/// "Driver has no valid catalog").
const ERROR_PRINTER_DRIVER_DOWNLOAD_NEEDED: u32 = 3019;

const DRIVER_SIGNATURE_HINT: &str = ". Windows refused the driver's signature: \
    Event Viewer, Applications and Services Logs, Microsoft, Windows, PrintService, \
    Admin shows event 869 \"Driver has no valid catalog\" for it";

/// Largest driver file read into memory.
const MAX_DRIVER_FILE: u64 = 64 * 1024 * 1024;

/// One file of a driver, with the bytes this installer writes or expects.
struct DriverFile {
    name: String,
    kind: FileKind,
    bytes: Vec<u8>,
    sha256: [u8; 32],
}

impl DriverFile {
    fn new(name: &str, kind: FileKind, bytes: Vec<u8>) -> Result<Self, String> {
        if !is_bare_file_name(name) {
            return Err(format!("refusing the driver file name {name:?}"));
        }
        let sha256 = sha256(&bytes);
        Ok(DriverFile {
            name: name.to_string(),
            kind,
            bytes,
            sha256,
        })
    }
}

/// Open an existing file without following a reparse point. Links,
/// junctions, folders and oversized files are refused. Other openers may
/// only read the file while it is open.
fn open_existing(path: &Path, access: u32) -> io::Result<fs::File> {
    let file = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(format!(
            "{} is a link, junction or other reparse point",
            path.display()
        )));
    }
    if !meta.is_file() {
        return Err(io::Error::other(format!("{} is not a file", path.display())));
    }
    if meta.len() > MAX_DRIVER_FILE {
        return Err(io::Error::other(format!("{} is too large", path.display())));
    }
    Ok(file)
}

/// [`open_existing`] for a file that a virus scanner or the spooler can hold
/// open for a moment, above all just after it was written: wait up to 3 seconds
/// for it.
fn open_existing_patiently(path: &Path, access: u32) -> io::Result<fs::File> {
    for _ in 0..10 {
        match open_existing(path, access) {
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            result => return result,
        }
    }
    open_existing(path, access)
}

/// Fail when `dir` is a reparse point or not a folder.
fn refuse_reparse_dir(dir: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(format!(
            "{} is a link, junction or other reparse point",
            dir.display()
        ));
    }
    if !meta.is_dir() {
        return Err(format!("{} is not a folder", dir.display()));
    }
    Ok(())
}

fn rewind(file: &fs::File) -> io::Result<()> {
    let mut file = file;
    file.seek(SeekFrom::Start(0)).map(|_| ())
}

/// The whole contents of an open file, read through its handle.
fn read_all(file: &fs::File, path: &Path) -> Result<Vec<u8>, String> {
    let read = || -> io::Result<Vec<u8>> {
        rewind(file)?;
        let mut bytes = Vec::new();
        file.take(MAX_DRIVER_FILE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_DRIVER_FILE {
            return Err(io::Error::other("the file is too large"));
        }
        Ok(bytes)
    };
    read().map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Mark an open file for deletion (it goes away when the handle closes).
/// The handle needs `DELETE` access.
fn delete_open_file(file: &fs::File) -> io::Result<()> {
    // FILE_DISPOSITION_INFO: a single BOOLEAN.
    #[repr(C)]
    struct Disposition {
        delete_file: u8,
    }
    let info = Disposition { delete_file: 1 };
    // SAFETY: valid handle; the buffer is a FILE_DISPOSITION_INFO of the
    // given size and outlives the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            (&info as *const Disposition).cast(),
            std::mem::size_of::<Disposition>() as u32,
        )
    };
    if ok == 0 {
        Err(os_error(last_error()))
    } else {
        Ok(())
    }
}

/// Create `path`, which must not exist (a link of that name is not
/// followed), and write `bytes`. A partly written file is deleted again.
fn create_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(FILE_GENERIC_READ | FILE_GENERIC_WRITE | DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let cleanup = match delete_open_file(&file) {
            Ok(()) => String::new(),
            Err(d) => format!(" (the partial file could not be deleted: {d})"),
        };
        return Err(format!("cannot write {}: {e}{cleanup}", path.display()));
    }
    Ok(())
}

/// Delete `path` if it still holds exactly `expected` (a file this run
/// wrote). A file the spooler already moved away is fine. A changed file
/// is left alone.
fn remove_written(path: &Path, expected: &[u8; 32]) -> Result<(), String> {
    let file = match open_existing_patiently(path, FILE_GENERIC_READ | DELETE) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot delete {}: {e}", path.display())),
    };
    let bytes = read_all(&file, path)?;
    if sha256(&bytes) != *expected {
        return Err(format!(
            "{} changed after this installer wrote it, so it was left in place",
            path.display()
        ));
    }
    delete_open_file(&file).map_err(|e| format!("cannot delete {}: {e}", path.display()))
}

/// A staged file this run wrote, with its SHA-256.
type Written = (PathBuf, [u8; 32]);

/// Delete every file in `written`. Returns the ones that are left and why.
fn remove_all_written(written: Vec<Written>) -> Vec<(Written, String)> {
    written
        .into_iter()
        .filter_map(|file| {
            let error = remove_written(&file.0, &file.1).err()?;
            Some((file, error))
        })
        .collect()
}

/// A file's signature: whether it is verified as Microsoft's and the
/// signer's common name.
struct Signature {
    microsoft: bool,
    signer: Option<String>,
    verified: bool,
    microsoft_root: bool,
}

impl Signature {
    fn none() -> Self {
        Signature {
            microsoft: false,
            signer: None,
            verified: false,
            microsoft_root: false,
        }
    }

    /// From [`win_verify`]'s (valid, signer, Microsoft root).
    fn from_verify((verified, signer, microsoft_root): (bool, Option<String>, bool)) -> Self {
        Signature {
            microsoft: is_microsoft_signer(verified, signer.as_deref(), microsoft_root),
            signer,
            verified,
            microsoft_root,
        }
    }

    fn describe(&self) -> String {
        signature_text(self.signer.as_deref(), self.verified, self.microsoft_root)
    }
}

fn trust_data() -> WINTRUST_DATA {
    // SAFETY: all-zero is a valid WINTRUST_DATA (integers and null
    // pointers).
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwProvFlags = WTD_REVOCATION_CHECK_NONE | WTD_CACHE_ONLY_URL_RETRIEVAL;
    data
}

/// Common name of the first signer's certificate in a verification state.
///
/// # Safety
/// `state` must be the `hWVTStateData` of a `WinVerifyTrust` call that
/// has not been closed yet.
unsafe fn signer_common_name(state: HANDLE) -> Option<String> {
    // SAFETY: open state from WinVerifyTrust (caller's contract).
    let provider = unsafe { WTHelperProvDataFromStateData(state) };
    if provider.is_null() {
        return None;
    }
    // SAFETY: valid provider data from the call above.
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    if signer.is_null() {
        return None;
    }
    // SAFETY: non-null signer owned by the open state.
    let signer = unsafe { &*signer };
    if signer.csCertChain == 0 || signer.pasCertChain.is_null() {
        return None;
    }
    // SAFETY: the chain has at least one element; element 0 is the signer.
    let cert = unsafe { (*signer.pasCertChain).pCert };
    if cert.is_null() {
        return None;
    }
    let oid = szOID_COMMON_NAME;
    // SAFETY: valid certificate context; a null buffer asks for the size.
    let len = unsafe {
        CertGetNameStringW(cert, CERT_NAME_ATTR_TYPE, 0, oid.cast(), null_mut(), 0)
    };
    if len <= 1 || len > 4096 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: the buffer holds `len` characters.
    let got = unsafe {
        CertGetNameStringW(cert, CERT_NAME_ATTR_TYPE, 0, oid.cast(), buf.as_mut_ptr(), len)
    };
    if got <= 1 || got > len {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..got as usize - 1]))
}

/// Whether the first signer's certificate chain in a verification
/// state ends in a Microsoft root (`CERT_CHAIN_POLICY_MICROSOFT_ROOT`,
/// with `dwFlags` 0, which accepts the Microsoft product roots).
///
/// # Safety
/// `state` must be the `hWVTStateData` of a `WinVerifyTrust` call that
/// has not been closed yet.
unsafe fn signer_chain_has_microsoft_root(state: HANDLE) -> bool {
    // SAFETY: open state from WinVerifyTrust (caller's contract).
    let provider = unsafe { WTHelperProvDataFromStateData(state) };
    if provider.is_null() {
        return false;
    }
    // SAFETY: valid provider data from the call above.
    let signer = unsafe { WTHelperGetProvSignerFromChain(provider, 0, 0, 0) };
    if signer.is_null() {
        return false;
    }
    // SAFETY: non-null signer owned by the open state.
    let chain = unsafe { (*signer).pChainContext };
    if chain.is_null() {
        return false;
    }
    // dwFlags 0: the Microsoft product roots (Windows files chain to
    // "Microsoft Root Certificate Authority 2010"). The application-root
    // flag would check only the 2011 application root and refuse them.
    let para = CERT_CHAIN_POLICY_PARA {
        cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
        dwFlags: 0,
        pvExtraPolicyPara: null_mut(),
    };
    // SAFETY: plain-data struct for which all-zero is valid.
    let mut status: CERT_CHAIN_POLICY_STATUS = unsafe { std::mem::zeroed() };
    status.cbSize = std::mem::size_of::<CERT_CHAIN_POLICY_STATUS>() as u32;
    // SAFETY: valid chain owned by the open state; para and status are
    // valid for the call.
    let ok = unsafe {
        CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_MICROSOFT_ROOT, chain, &para, &mut status)
    };
    microsoft_root_verdict(ok != 0, status.dwError)
}

/// Run `WinVerifyTrust` (generic Authenticode policy, no revocation
/// fetch) and close its state again. Returns whether the signature is
/// valid, the signer's common name, and whether its chain ends in a
/// Microsoft root.
fn win_verify(data: &mut WINTRUST_DATA) -> (bool, Option<String>, bool) {
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    // SAFETY: `data` and the structures and strings it points to are valid
    // for the call (callers keep them alive).
    let status = unsafe {
        WinVerifyTrust(null_mut(), &mut action, (&mut *data as *mut WINTRUST_DATA).cast())
    };
    let (signer, microsoft_root) = if data.hWVTStateData.is_null() {
        (None, false)
    } else {
        // SAFETY: the state is open until the close call below.
        unsafe {
            (
                signer_common_name(data.hWVTStateData),
                signer_chain_has_microsoft_root(data.hWVTStateData),
            )
        }
    };
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: closes the state the call above opened.
    unsafe {
        WinVerifyTrust(null_mut(), &mut action, (&mut *data as *mut WINTRUST_DATA).cast());
    }
    (status == 0, signer, microsoft_root)
}

/// Releases a catalog admin context.
struct CatAdmin(isize);

impl Drop for CatAdmin {
    fn drop(&mut self) {
        // SAFETY: a context from CryptCATAdminAcquireContext2, released once.
        unsafe {
            CryptCATAdminReleaseContext(self.0, 0);
        }
    }
}

/// Check the catalogs that list the open file's SHA-256 hash. Returns the
/// first Microsoft verdict, else the first catalog's verdict.
fn catalog_signature(file: &fs::File, path: &Path) -> Result<Signature, String> {
    let mut admin = 0isize;
    let algorithm = to_wide("SHA256");
    // SAFETY: valid out pointer and NUL-terminated algorithm name.
    let ok = unsafe {
        CryptCATAdminAcquireContext2(&mut admin, null(), algorithm.as_ptr(), null(), 0)
    };
    if ok == 0 || admin == 0 {
        return Err(error_text("CryptCATAdminAcquireContext2", last_error()));
    }
    let admin = CatAdmin(admin);
    rewind(file).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut hash = [0u8; 64];
    let mut hash_len = hash.len() as u32;
    // SAFETY: valid admin context and file handle; the buffer holds
    // `hash_len` bytes.
    let ok = unsafe {
        CryptCATAdminCalcHashFromFileHandle2(
            admin.0,
            file.as_raw_handle() as HANDLE,
            &mut hash_len,
            hash.as_mut_ptr(),
            0,
        )
    };
    if ok == 0 {
        return Err(error_text(
            &format!("hashing {} for the catalog check", path.display()),
            last_error(),
        ));
    }
    if hash_len == 0 || hash_len as usize > hash.len() {
        return Err(format!("bad catalog hash length for {}", path.display()));
    }
    let tag = to_wide(&hex_upper(&hash[..hash_len as usize]));
    let member = path_wide(path);
    let mut first = Signature::none();
    let mut previous = 0isize;
    for _ in 0..64 {
        // SAFETY: valid admin context and hash. `previous` is the catalog
        // returned by the last call (released by this call) or 0.
        let catalog = unsafe {
            CryptCATAdminEnumCatalogFromHash(admin.0, hash.as_ptr(), hash_len, 0, &mut previous)
        };
        if catalog == 0 {
            break;
        }
        previous = catalog;
        let mut info = CATALOG_INFO {
            cbStruct: std::mem::size_of::<CATALOG_INFO>() as u32,
            wszCatalogFile: [0; 260],
        };
        // SAFETY: valid catalog context and output structure.
        if unsafe { CryptCATCatalogInfoFromContext(catalog, &mut info, 0) } == 0
            || !info.wszCatalogFile.contains(&0)
        {
            continue;
        }
        let mut catalog_info = WINTRUST_CATALOG_INFO {
            cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
            dwCatalogVersion: 0,
            pcwszCatalogFilePath: info.wszCatalogFile.as_ptr(),
            pcwszMemberTag: tag.as_ptr(),
            pcwszMemberFilePath: member.as_ptr(),
            hMemberFile: file.as_raw_handle() as HANDLE,
            pbCalculatedFileHash: hash.as_mut_ptr(),
            cbCalculatedFileHash: hash_len,
            pcCatalogContext: null_mut(),
            hCatAdmin: admin.0,
        };
        let mut data = trust_data();
        data.dwUnionChoice = WTD_CHOICE_CATALOG;
        data.Anonymous.pCatalog = &mut catalog_info;
        let verdict = Signature::from_verify(win_verify(&mut data));
        if verdict.microsoft {
            // SAFETY: the catalog context was not handed back to the enum
            // call, so it is released here, once.
            unsafe {
                CryptCATAdminReleaseCatalogContext(admin.0, catalog, 0);
            }
            return Ok(verdict);
        }
        if first.signer.is_none() {
            first = verdict;
        }
    }
    Ok(first)
}

/// Verify the signature of an open file: embedded Authenticode first, then
/// the system catalogs. Only a valid signature by "Microsoft Windows" whose
/// chain ends in a Microsoft root counts as Microsoft's.
fn signature_of(file: &fs::File, path: &Path) -> Result<Signature, String> {
    rewind(file).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let wide_path = path_wide(path);
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide_path.as_ptr(),
        hFile: file.as_raw_handle() as HANDLE,
        pgKnownSubject: null_mut(),
    };
    let mut data = trust_data();
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut file_info;
    let embedded = Signature::from_verify(win_verify(&mut data));
    if embedded.microsoft {
        return Ok(embedded);
    }
    let catalog = catalog_signature(file, path)?;
    if catalog.microsoft || embedded.signer.is_none() {
        return Ok(catalog);
    }
    Ok(embedded)
}

/// What holds `file.name` at `path`.
fn inspect(path: &Path, file: &DriverFile) -> Result<Found, String> {
    let handle = match open_existing(path, FILE_GENERIC_READ) {
        Ok(handle) => handle,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Found::Absent),
        Err(e) => return Err(format!("cannot check {}: {e}", path.display())),
    };
    let sha256 = sha256(&read_all(&handle, path)?);
    let signature = match file.kind {
        FileKind::MicrosoftUniDrv => signature_of(&handle, path)?,
        FileKind::Ours => Signature::none(),
    };
    Ok(Found::Present {
        microsoft: signature.microsoft,
        signer: signature.signer,
        same_bytes: sha256 == file.sha256,
        sha256,
    })
}

/// A missing terminator can hide extra dependencies, so the entire list
/// must fit inside the spooler buffer.
fn multi_sz_in_buffer(buf: &[u8], ptr: *const u16) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut next = ptr;
    for _ in 0..256 {
        let units = crate::wide::wide_in_buffer(buf, next)?;
        if units.is_empty() {
            return Some(out);
        }
        next = next.wrapping_add(units.len() + 1);
        out.push(String::from_utf16(&units).ok()?);
    }
    None
}

/// Whether the file at `path` is verified as Microsoft's (`Ok(None)` when
/// absent).
fn microsoft_file_at(path: &Path) -> Result<Option<(bool, Option<String>)>, String> {
    let file = match open_existing(path, FILE_GENERIC_READ) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot check {}: {e}", path.display())),
    };
    let signature = signature_of(&file, path)?;
    Ok(Some((signature.microsoft, signature.signer)))
}

/// Folders that can hold Microsoft's UniDrv files, each once: the version-3
/// folder first, then the `ntprint.inf` driver store and `System32`.
fn unidrv_folders(machine: Machine, version3: &Path) -> Result<Vec<PathBuf>, String> {
    let system = system_dir()?;
    let arch_dir = machine.driver_store_subdir();
    let mut store_dirs: Vec<PathBuf> = Vec::new();
    if let Some(dir) = ntprint_store_dir() {
        store_dirs.push(dir.join(arch_dir));
    }
    store_dirs.extend(
        scan_ntprint_store_dirs(&system, machine)
            .into_iter()
            .map(|dir| dir.join(arch_dir)),
    );
    store_dirs.push(system);
    // The same folder can be reached as System32 and system32: try it once.
    Ok(dedupe_paths_ignore_case(
        std::iter::once(version3.to_path_buf())
            .chain(store_dirs)
            .collect(),
    ))
}

/// Contents and signature of a UniDrv file, `None` when there is none at
/// `path`. A file that cannot be read or is built for another architecture is
/// an error.
fn read_unidrv_file(
    path: &Path,
    name: &str,
    machine: Machine,
) -> Result<Option<(Vec<u8>, Signature)>, String> {
    let file = match open_existing(path, FILE_GENERIC_READ) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
        Ok(file) => file,
    };
    let bytes = read_all(&file, path)?;
    // STDNAMES.GPD is text: only the DLLs are PE images.
    if crate::driver_files::is_pe_name(name) {
        check_pe_machine(&mut io::Cursor::new(&bytes), machine)?;
    }
    let signature = signature_of(&file, path)?;
    Ok(Some((bytes, signature)))
}

/// The verified Microsoft copy of `name` with the highest version outside the
/// version-3 folder, for a user who has to restore it there.
fn microsoft_copy(machine: Machine, version3: &Path, name: &str) -> Option<PathBuf> {
    let copies: Vec<(PathBuf, Option<u64>)> = unidrv_folders(machine, version3)
        .ok()?
        .into_iter()
        .filter(|dir| dir != version3)
        .filter_map(|dir| {
            let path = dir.join(name);
            let (bytes, signature) = read_unidrv_file(&path, name, machine).ok()??;
            signature.microsoft.then(|| (path, pe_file_version(&bytes)))
        })
        .collect();
    let versions: Vec<Option<u64>> = copies.iter().map(|(_, version)| *version).collect();
    let index = pick_highest_version(&versions)?;
    copies.into_iter().nth(index).map(|(path, _)| path)
}

/// [`unidrv_repair`] with the best source on this PC.
fn unidrv_repair_here(machine: Machine, version3: &Path, name: &str) -> String {
    let source = microsoft_copy(machine, version3, name);
    unidrv_repair(
        &version3.display().to_string(),
        name,
        source.as_deref().and_then(Path::to_str),
    )
}

/// Microsoft's UniDrv files to install: per name the version-3 copy when it
/// is verified as Microsoft's, otherwise the verified Microsoft copy with
/// the highest file version from the `ntprint.inf` driver store (or, on old
/// Windows, `System32`). Every candidate is checked and gets a line in
/// `lines`. Read-only.
fn microsoft_unidrv_sources(
    machine: Machine,
    version3: &Path,
    lines: &mut Vec<CheckLine>,
) -> Result<Vec<DriverFile>, String> {
    let dirs = unidrv_folders(machine, version3)?;
    let mut sources = Vec::new();
    let mut missing = Vec::new();
    for name in UNIDRV_FILES {
        let mut candidates: Vec<(PathBuf, Vec<u8>, bool)> = Vec::new();
        let mut unusable: Vec<String> = Vec::new();
        for dir in dirs.iter().map(PathBuf::as_path) {
            let path = dir.join(name);
            let check = format!("candidate {}", path.display());
            let in_version3 = dir == version3;
            let (bytes, signature) = match read_unidrv_file(&path, name, machine) {
                Ok(None) => continue,
                Ok(Some(read)) => read,
                Err(e) if in_version3 => {
                    lines.push(CheckLine::from_error(&check, &e));
                    continue;
                }
                // One bad copy elsewhere must not stop an install that has a
                // good one. The source line below names it, because it may
                // have been the newest.
                Err(e) => {
                    lines.push(CheckLine::pass(&check, &format!("not used: {e}")));
                    unusable.push(path.display().to_string());
                    continue;
                }
            };
            let detail = format!(
                "{}, version {}, SHA-256 {}",
                signature.describe(),
                version_text(pe_file_version(&bytes)),
                hash_prefix(&sha256(&bytes))
            );
            // Another vendor's copy is only a failure in the version-3
            // folder, which the driver shares; elsewhere it is skipped.
            lines.push(match (signature.microsoft, in_version3) {
                (true, _) => CheckLine::pass(&check, &detail),
                (false, true) => CheckLine::fail(
                    &check,
                    &format!(
                        "not Microsoft's: {detail}. {}",
                        unidrv_repair_here(machine, version3, name)
                    ),
                ),
                (false, false) => {
                    CheckLine::pass(&check, &format!("not Microsoft's, not used: {detail}"))
                }
            });
            if signature.microsoft {
                candidates.push((path, bytes, in_version3));
            }
        }
        let chosen = match candidates.iter().position(|(_, _, v3)| *v3) {
            Some(index) => {
                unusable.clear();
                Some(index)
            }
            None => {
                let versions: Vec<Option<u64>> = candidates
                    .iter()
                    .map(|(_, bytes, _)| pe_file_version(bytes))
                    .collect();
                pick_highest_version(&versions)
            }
        };
        let skipped = if unusable.is_empty() {
            String::new()
        } else {
            format!(" (unusable: {})", unusable.join(", "))
        };
        let Some(chosen) = chosen else {
            lines.push(CheckLine::fail(
                &format!("source {name}"),
                &format!(
                    "no verified Microsoft {name} (signer \"{MICROSOFT_SIGNER}\", Microsoft \
                     root) in {} or the Windows driver store{skipped}",
                    version3.display()
                ),
            ));
            missing.push(name);
            continue;
        };
        let (path, bytes, _) = candidates.swap_remove(chosen);
        lines.push(CheckLine::pass(
            &format!("source {name}"),
            &format!(
                "{}, version {}, SHA-256 {}{skipped}",
                path.display(),
                version_text(pe_file_version(&bytes)),
                hash_prefix(&sha256(&bytes))
            ),
        ));
        sources.push(DriverFile::new(name, FileKind::MicrosoftUniDrv, bytes)?);
    }
    if missing.is_empty() {
        Ok(sources)
    } else {
        Err(format!("cannot find Microsoft's {}", missing.join(", ")))
    }
}

/// One `DRIVER_INFO_3` entry: the file the spooler reads (`path`) and the
/// text passed for it (a bare name or a full path).
struct Entry {
    name: String,
    path: PathBuf,
    text: String,
}

fn entry_text(entries: &[Entry], name: &str) -> Result<String, String> {
    entries
        .iter()
        .find(|e| e.name == name)
        .map(|e| e.text.clone())
        .ok_or_else(|| format!("no driver file entry for {name}"))
}

/// Register one driver variant with `AddPrinterDriverW` (the only add call
/// used: `AddPrinterDriverExW` with `APD_COPY_NEW_FILES` was measured to
/// copy another vendor's older UniDrv files over the shared version-3
/// copies).
fn add_driver(
    variant: &DriverVariant,
    machine: Machine,
    names: &DriverFileNames,
    entries: &[Entry],
) -> Result<(), String> {
    let mut name = to_wide(variant.name);
    let mut environment = to_wide(machine.environment());
    let mut driver_path = to_wide(&entry_text(entries, &names.driver)?);
    let mut data_file = to_wide(&entry_text(entries, &names.data)?);
    let mut config_file = to_wide(&entry_text(entries, &names.config)?);
    let mut datatype = to_wide("RAW");
    let dependents = names
        .dependents
        .iter()
        .map(|n| entry_text(entries, n))
        .collect::<Result<Vec<_>, _>>()?;
    let mut dependent = multi_sz(&dependents);
    let info = DRIVER_INFO_3W {
        cVersion: 3,
        pName: name.as_mut_ptr(),
        pEnvironment: environment.as_mut_ptr(),
        pDriverPath: driver_path.as_mut_ptr(),
        pDataFile: data_file.as_mut_ptr(),
        pConfigFile: config_file.as_mut_ptr(),
        pHelpFile: null_mut(),
        pDependentFiles: dependent.as_mut_ptr(),
        // No language monitor: the queues print through Windows' own USB
        // port monitor, and MONITOR_NAME is a port monitor (on many PCs the
        // vendor's), never a language monitor.
        pMonitorName: null_mut(),
        pDefaultDataType: datatype.as_mut_ptr(),
    };
    // SAFETY: `info` and the strings it points to outlive the call.
    let ok = unsafe { AddPrinterDriverW(null(), 3, (&info as *const DRIVER_INFO_3W).cast()) };
    if ok != 0 {
        return Ok(());
    }
    let code = last_error();
    let mut text = error_text(&format!("AddPrinterDriver({})", variant.name), code);
    if code == ERROR_PRINTER_DRIVER_DOWNLOAD_NEEDED {
        text.push_str(DRIVER_SIGNATURE_HINT);
    }
    Err(text)
}

/// Right before the spooler call: each entry's file is checked at the exact
/// path the spooler reads: owner and DACL, UniDrv verified as
/// Microsoft's, ours with our SHA-256. Returns the SHA-256 passed per name.
fn verify_entries(
    entries: &[Entry],
    files: &[&DriverFile],
    spooler: &[String],
) -> Result<Vec<(String, [u8; 32])>, String> {
    let mut passed = Vec::new();
    for file in files {
        let entry = entries
            .iter()
            .find(|e| e.name == file.name)
            .ok_or_else(|| format!("no driver file entry for {}", file.name))?;
        let path = &entry.path;
        let handle = open_existing(path, FILE_GENERIC_READ)
            .map_err(|e| format!("cannot check {}: {e}", path.display()))?;
        check_spooler_object(&handle, path, spooler)?;
        let hash = sha256(&read_all(&handle, path)?);
        match file.kind {
            FileKind::MicrosoftUniDrv => {
                let signature = signature_of(&handle, path)?;
                if !signature.microsoft {
                    return Err(format!(
                        "{} is not verified as Microsoft's UniDrv file (signer: {}); no driver \
                         was added",
                        path.display(),
                        signer_text(signature.signer.as_deref())
                    ));
                }
            }
            FileKind::Ours => {
                if hash != file.sha256 {
                    return Err(format!(
                        "{} changed after this installer wrote it; no driver was added",
                        path.display()
                    ));
                }
            }
        }
        passed.push((file.name.clone(), hash));
    }
    Ok(passed)
}

/// Delete driver `name` (version 3) and the files no other driver uses.
fn delete_driver(name: &str, machine: Machine) -> Result<(), String> {
    let wide_name = to_wide(name);
    let environment = to_wide(machine.environment());
    // SAFETY: NUL-terminated strings that outlive the call.
    let ok = unsafe {
        DeletePrinterDriverExW(
            null(),
            environment.as_ptr(),
            wide_name.as_ptr(),
            DPD_DELETE_UNUSED_FILES | DPD_DELETE_SPECIFIC_VERSION,
            3,
        )
    };
    if ok == 0 {
        Err(error_text(&format!("DeletePrinterDriverEx({name})"), last_error()))
    } else {
        Ok(())
    }
}

/// The registration and the name used to select it must come from the
/// same enumeration because drivers can change between calls.
fn installed_drivers(machine: Machine) -> Result<EnumBuffer, String> {
    let environment = to_wide(machine.environment());
    let list = EnumBuffer::fill(|buf, size, needed, returned| {
        // SAFETY: The buffer is null with size zero or writable for the requested size.
        unsafe { EnumPrinterDriversW(null(), environment.as_ptr(), 3, buf, size, needed, returned) }
    })
    .map_err(|e| format!("Cannot list the printer drivers ({e})."))?;
    // SAFETY: Level 3 supplies DRIVER_INFO_3W structures.
    let drivers = unsafe { list.entries::<DRIVER_INFO_3W>() };
    if drivers.len() != list.count
        || drivers.iter().any(|info| {
            crate::wide::wide_in_buffer(list.bytes(), info.pName)
                .is_none_or(|units| units.is_empty() || String::from_utf16(&units).is_err())
        })
    {
        return Err("The spooler returned an incomplete list of driver names.".into());
    }
    Ok(list)
}

fn read_registration(buf: &[u8], info: &DRIVER_INFO_3W) -> Result<DriverRegistration, String> {
    let read = |ptr: *const u16, field: &str| {
        crate::wide::wide_in_buffer(buf, ptr)
            .and_then(|units| String::from_utf16(&units).ok())
            .ok_or_else(|| format!("The spooler returned an unreadable {field}."))
    };
    Ok(DriverRegistration {
        version: info.cVersion,
        name: read(info.pName, "driver name")?,
        environment: read(info.pEnvironment, "environment")?,
        driver: read(info.pDriverPath, "driver path")?,
        data: read(info.pDataFile, "data file path")?,
        config: read(info.pConfigFile, "configuration file path")?,
        dependents: multi_sz_in_buffer(buf, info.pDependentFiles)
            .ok_or("The spooler returned an incomplete dependent file list.")?,
        monitor: if info.pMonitorName.is_null() {
            None
        } else {
            Some(read(info.pMonitorName, "language monitor name")?)
        },
        datatype: Some(read(info.pDefaultDataType, "default datatype")?),
        help: if info.pHelpFile.is_null() {
            None
        } else {
            Some(read(info.pHelpFile, "help file path")?)
        },
    })
}

/// What [`check_registered_driver`] found.
#[derive(Default)]
struct RegisteredCheck {
    /// Reasons to delete the driver again.
    problems: Vec<String>,
    /// Reasons for the next run to refuse the driver. No add on real Windows
    /// has shown any so far, so they do not undo a driver that may well work.
    warnings: Vec<String>,
}

/// After the add: read the registered driver back and judge it with
/// [`after_add_problems`] and [`driver_settings_problems`], then with the rule
/// the next run applies to an installed driver ([`driver_differences`]).
fn check_registered_driver(
    variant: &DriverVariant,
    target: &Target,
    names: &DriverFileNames,
    own: &[(String, [u8; 32])],
    before: &UniDrvHashes,
    after: &UniDrvHashes,
    passed: &[(String, [u8; 32])],
) -> Result<RegisteredCheck, String> {
    let list = installed_drivers(target.machine)?;
    // SAFETY: The driver enumeration uses level 3.
    let drivers = unsafe { list.entries::<DRIVER_INFO_3W>() };
    let Some(info) = drivers.iter().find(|d| {
        d.cVersion == 3
            && crate::wide::wide_in_buffer(list.bytes(), d.pName)
                .is_some_and(|name| wide_eq(&name, variant.name))
    }) else {
        return Ok(RegisteredCheck {
            problems: vec![format!("driver {} is not listed after the add", variant.name)],
            warnings: Vec::new(),
        });
    };
    let registration = read_registration(list.bytes(), info)?;
    let version3_text = target.version3.to_string_lossy();

    let mut files = Vec::new();
    for registered in files_to_verify(
        &registration.driver,
        &registration.config,
        &registration.dependents,
    ) {
        let path = PathBuf::from(&registered);
        let (microsoft, ours, signer) = match open_existing_patiently(&path, FILE_GENERIC_READ) {
            Err(e) => (false, false, Some(format!("unreadable: {e}"))),
            Ok(file) => {
                let ours = match target.ui_sha256 {
                    Some(expected) => {
                        path.file_name()
                            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(OEM_UI_DLL))
                            && sha256(&read_all(&file, &path)?) == expected
                    }
                    None => false,
                };
                let signature = signature_of(&file, &path)?;
                (signature.microsoft, ours, signature.signer)
            }
        };
        files.push(RegisteredFile {
            in_version3: is_in_folder(&registered, &version3_text),
            path: registered,
            microsoft,
            ours,
            signer,
        });
    }
    let mut problems = after_add_problems(&files, before, after, passed);
    problems.extend(driver_settings_problems(
        registration.monitor.as_deref(),
        registration.datatype.as_deref(),
    ));
    if !problems.is_empty() {
        return Ok(RegisteredCheck {
            problems,
            warnings: Vec::new(),
        });
    }
    let states: Vec<_> = names
        .files
        .iter()
        .map(|(name, kind)| {
            let state =
                version3_state(target.version3, name, *kind, target.machine, &target.spooler);
            (name.clone(), state)
        })
        .collect();
    let warnings = driver_differences(
        &registration,
        variant.name,
        target.machine.environment(),
        &version3_text,
        names,
        own,
        &states,
    )
    .iter()
    .map(|difference| after_add_warning(variant.name, difference))
    .collect();
    Ok(RegisteredCheck { problems, warnings })
}

/// What each of `names` in the version-3 folder holds now.
fn files_now(version3: &Path, names: &[String]) -> Vec<(String, FileNow)> {
    let read = |name: &String| {
        let path = version3.join(name);
        match open_existing_patiently(&path, FILE_GENERIC_READ) {
            Ok(file) => read_all(&file, &path).map(|bytes| FileNow::Hash(sha256(&bytes))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(FileNow::Absent),
            Err(e) => Err(format!("cannot check {}: {e}", path.display())),
        }
        .unwrap_or_else(FileNow::Unreadable)
    };
    names.iter().map(|name| (name.clone(), read(name))).collect()
}

/// A version-3 file saved before the add.
struct Saved {
    name: String,
    bytes: Vec<u8>,
    sha256: [u8; 32],
}

/// Copy `saved` into a new folder that only Administrators and SYSTEM can
/// write (`%ProgramFiles%\Wrongta\driver-backup-<pid>-<ns>`). Refused if it
/// already exists or is a reparse point.
fn write_backup(saved: &[Saved]) -> Result<PathBuf, String> {
    let base = install_dir()?;
    ensure_secure_dir(&base)?;
    let backup = base.join(format!("driver-backup-{}", unique_suffix()));
    create_secure_dir(&backup)
        .map_err(|e| format!("cannot create the backup folder {}: {e}", backup.display()))?;
    refuse_reparse_dir(&backup)?;
    for file in saved {
        create_new_file(&backup.join(&file.name), &file.bytes)?;
    }
    Ok(backup)
}

/// Put the saved copy of `file` back into `version3` and check its SHA-256.
/// `aside` is explained at [`replace_with_bytes`].
fn restore_one(version3: &Path, file: &Saved, aside: bool) -> Result<(), ReplaceError> {
    let path = version3.join(&file.name);
    replace_with_bytes(&path, &file.bytes, aside)?;
    let now = open_existing_patiently(&path, FILE_GENERIC_READ)
        .map_err(|e| e.to_string())
        .and_then(|check| read_all(&check, &path))
        .map_err(ReplaceError::Failed)?;
    if sha256(&now) != file.sha256 {
        return Err(ReplaceError::Failed("the SHA-256 differs after the restore".into()));
    }
    Ok(())
}

/// [`restore_one`] for a file that is in use. A process can hold the file a
/// little longer after its service has stopped, and programs with an open
/// print dialog hold it too, so try for 5 seconds and then rename it aside.
fn restore_in_use(version3: &Path, file: &Saved) -> Result<(), ReplaceError> {
    for _ in 0..10 {
        match restore_one(version3, file, false) {
            Err(ReplaceError::InUse(_)) => {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            result => return result,
        }
    }
    restore_one(version3, file, true)
}

/// Closes a service control handle.
struct ServiceHandle(SC_HANDLE);

impl Drop for ServiceHandle {
    fn drop(&mut self) {
        // SAFETY: a handle from OpenSCManagerW/OpenServiceW, closed once.
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

impl Service for ServiceHandle {
    fn stop(&mut self) -> Result<(), String> {
        // SAFETY: SERVICE_STATUS accepts zero initialization.
        let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: The service handle is open and the status buffer is writable.
        if unsafe { ControlService(self.0, SERVICE_CONTROL_STOP, &mut status) } == 0 {
            let code = last_error();
            if code == ERROR_DEPENDENT_SERVICES_RUNNING {
                return Err(
                    "The Print Spooler was not stopped, because other running services depend on \
                     it. `net stop spooler /y` names and stops them too. Start them again \
                     afterwards."
                        .into(),
                );
            }
            if !matches!(code, ERROR_SERVICE_NOT_ACTIVE | ERROR_SERVICE_REQUEST_TIMEOUT) {
                return Err(format!("{}.", error_text("Stopping the Print Spooler", code)));
            }
        }
        Ok(())
    }

    fn status(&mut self) -> Result<State, String> {
        // SAFETY: SERVICE_STATUS accepts zero initialization.
        let mut status: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        // SAFETY: The service handle is open and the status buffer is writable.
        if unsafe { QueryServiceStatus(self.0, &mut status) } == 0 {
            return Err(format!("{}.", error_text("QueryServiceStatus(Spooler)", last_error())));
        }
        Ok(match status.dwCurrentState {
            SERVICE_STOPPED => State::Stopped,
            SERVICE_RUNNING => State::Running,
            _ => State::Pending,
        })
    }

    fn start(&mut self) -> Result<(), String> {
        // SAFETY: The service handle is open and no arguments are supplied.
        if unsafe { StartServiceW(self.0, 0, null()) } == 0 {
            let code = last_error();
            if code != windows_sys::Win32::Foundation::ERROR_SERVICE_ALREADY_RUNNING {
                return Err(format!("{}.", error_text("Restarting the Print Spooler", code)));
            }
        }
        Ok(())
    }

    fn pause(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}

/// Stop the Print Spooler, run `work`, start the spooler again (see
/// [`spooler::with_stopped`]).
fn with_spooler_stopped<T>(work: impl FnOnce() -> T) -> Result<(T, Option<String>), String> {
    // SAFETY: null machine and database name select the local default.
    let manager = unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err(error_text("OpenSCManager", last_error()));
    }
    let manager = ServiceHandle(manager);
    let name = to_wide("Spooler");
    // SAFETY: valid manager handle and NUL-terminated name.
    let service = unsafe {
        OpenServiceW(manager.0, name.as_ptr(), SERVICE_STOP | SERVICE_START | SERVICE_QUERY_STATUS)
    };
    if service.is_null() {
        return Err(error_text("OpenService(Spooler)", last_error()));
    }
    spooler::with_stopped(&mut ServiceHandle(service), work)
}

/// Restore `names` in the version-3 folder from `saved`. Files in use
/// are restored with the Print Spooler stopped. Returns what is left to do.
fn restore_files(version3: &Path, backup: &Path, saved: &[Saved], names: &[String]) -> Vec<String> {
    let mut failed = Vec::new();
    let mut other = Vec::new();
    let mut in_use = Vec::new();
    let text = |file: &Saved, e: ReplaceError| match e {
        ReplaceError::InUse(e) => format!("{}: it is in use ({e})", file.name),
        ReplaceError::Failed(e) => format!("{}: {e}", file.name),
    };
    for name in names {
        let Some(file) = saved.iter().find(|s| s.name.eq_ignore_ascii_case(name)) else {
            failed.push(format!("{name}: not in the backup"));
            continue;
        };
        match restore_one(version3, file, false) {
            Ok(()) => {}
            Err(ReplaceError::InUse(_)) => in_use.push(file),
            Err(e) => failed.push(text(file, e)),
        }
    }
    if !in_use.is_empty() {
        let stopped = with_spooler_stopped(|| {
            in_use
                .iter()
                .filter_map(|file| restore_in_use(version3, file).err().map(|e| text(file, e)))
                .collect::<Vec<_>>()
        });
        match stopped {
            Ok((problems, restart)) => {
                failed.extend(problems);
                other.extend(restart);
            }
            // The files can still be renamed aside. The running spooler then
            // keeps the wrong copy loaded until it is restarted.
            Err(e) => {
                let before = failed.len();
                failed.extend(
                    in_use
                        .iter()
                        .filter_map(|file| restore_one(version3, file, true).err().map(|e| text(file, e))),
                );
                other.push(if failed.len() == before {
                    format!(
                        "The files in use were restored while the Print Spooler was running. \
                         Restart Windows, so that every program loads them. ({e})"
                    )
                } else {
                    e
                });
            }
        }
    }
    failed
        .into_iter()
        .map(|problem| {
            format!(
                "RESTORE FAILED: {problem}. The original copy is kept in {}; copy it back to {} \
                 by hand",
                backup.display(),
                version3.display()
            )
        })
        .chain(other)
        .collect()
}

/// Back up the version-3 files the driver names, refuse a shared file that
/// differs from what we pass, add the driver, check it, and on any
/// problem delete it and restore the changed version-3 files.
fn add_and_check(
    target: &Target,
    variant: &DriverVariant,
    names: &DriverFileNames,
    entries: &[Entry],
    files: &[&DriverFile],
) -> Result<Vec<String>, String> {
    let passed = verify_entries(entries, files, &target.spooler)?;
    let dir3_text = target.version3.display().to_string();
    let mut saved = Vec::new();
    for file in files {
        let path = target.version3.join(&file.name);
        let state = match open_existing(&path, FILE_GENERIC_READ) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Version3State::Absent,
            Err(e) => return Err(format!("cannot check {}: {e}", path.display())),
            Ok(handle) => {
                check_spooler_object(&handle, &path, &target.spooler)?;
                let bytes = read_all(&handle, &path)?;
                let hash = sha256(&bytes);
                let signature = match file.kind {
                    FileKind::MicrosoftUniDrv => signature_of(&handle, &path)?,
                    FileKind::Ours => Signature::none(),
                };
                saved.push(Saved {
                    name: file.name.clone(),
                    bytes,
                    sha256: hash,
                });
                Version3State::Present {
                    microsoft: signature.microsoft,
                    signer: signature.signer,
                    sha256: hash,
                }
            }
        };
        let passed_hash = passed
            .iter()
            .find(|(name, _)| *name == file.name)
            .map(|(_, hash)| *hash)
            .ok_or_else(|| format!("{} was not checked", file.name))?;
        version3_precheck(&dir3_text, &file.name, file.kind, &state, &passed_hash)?;
    }
    let all_names: Vec<String> = files.iter().map(|f| f.name.clone()).collect();
    let before: Vec<(String, Option<[u8; 32]>)> = all_names
        .iter()
        .map(|name| {
            let hash = saved.iter().find(|s| &s.name == name).map(|s| s.sha256);
            (name.clone(), hash)
        })
        .collect();
    let backup = write_backup(&saved)?;

    let added = add_driver(variant, target.machine, names, entries);
    let after = compare_after_add(&before, &files_now(target.version3, &all_names), &passed);
    let mut problems = after.unreadable;
    let mut warnings = Vec::new();
    if added.is_ok() {
        let own: Vec<_> = files
            .iter()
            .filter(|file| file.kind == FileKind::Ours)
            .map(|file| (file.name.clone(), file.sha256))
            .collect();
        match check_registered_driver(
            variant,
            target,
            names,
            &own,
            &before,
            &after.hashes,
            &passed,
        ) {
            Ok(check) => {
                problems.extend(check.problems);
                warnings = check.warnings;
            }
            Err(e) => problems.push(e),
        }
    }
    let restore = after.restore;
    for name in &restore {
        if !problems.iter().any(|p| p.contains(name.as_str())) {
            problems.push(format!("the shared {name} of {dir3_text} changed during the add"));
        }
    }
    if added.is_ok() && problems.is_empty() {
        if let Err(e) = fs::remove_dir_all(&backup) {
            warnings.push(format!("cannot delete the backup folder {}: {e}", backup.display()));
        }
        return Ok(warnings);
    }
    let mut report = Vec::new();
    match &added {
        Err(e) => report.push(e.clone()),
        Ok(()) => {
            report.push(format!(
                "driver {} failed the check after it was added: {}",
                variant.name,
                problems.join("; ")
            ));
            report.push(match delete_driver(variant.name, target.machine) {
                Ok(()) => {
                    let now = files_now(target.version3, &all_names);
                    let gone = deleted_with_driver(&before, &now, &restore);
                    if gone.is_empty() {
                        "the driver was deleted again".to_string()
                    } else {
                        format!(
                            "the driver was deleted again, and with it {}, which no other driver \
                             uses",
                            gone.join(", ")
                        )
                    }
                }
                Err(e) => format!(
                    "deleting the driver again failed too ({e}); remove it in Print Management"
                ),
            });
        }
    }
    if added.is_err() && !problems.is_empty() {
        report.push(problems.join("; "));
    }
    if !restore.is_empty() {
        let failures = restore_files(target.version3, &backup, &saved, &restore);
        if failures.is_empty() {
            report.push(format!(
                "restored {} in {dir3_text} from the backup {}",
                restore.join(", "),
                backup.display()
            ));
        } else {
            report.extend(failures);
        }
    }
    report.push(format!("the backup is kept in {}", backup.display()));
    Err(report.join(". "))
}

/// The variant-specific files (GPD, and the INI with the UI plug-in).
fn variant_files(
    variant: &DriverVariant,
    include_ui_plugin: bool,
) -> Result<(DriverFileNames, Vec<DriverFile>), String> {
    let config = GpdConfig::for_variant(variant);
    let (gpd_name, ini_name) = (config.file_name(), config.ini_file_name());
    let names = driver_file_names(&gpd_name, &ini_name, include_ui_plugin);
    let mut own = vec![DriverFile::new(
        &gpd_name,
        FileKind::Ours,
        generate_gpd(&config).into_bytes(),
    )?];
    if include_ui_plugin {
        own.push(DriverFile::new(
            &ini_name,
            FileKind::Ours,
            generate_ini().into_bytes(),
        )?);
    }
    Ok((names, own))
}

/// Register every driver variant: [`plan_drivers`] (read-only checks),
/// then [`apply_drivers`] only when every check passed.
pub fn install_drivers_with(
    variants: &[&'static DriverVariant],
    options: DriverAddOptions,
) -> Result<DriverInstall, String> {
    let DriverOutcome { done, error, .. } = install_drivers(variants, options, true);
    match error {
        None => Ok(done),
        Some(error) => Err(std::iter::once(error).chain(done.warnings).collect::<Vec<_>>().join("; ")),
    }
}

/// [`install_drivers_with`] for a run that may have no printer connected (see
/// [`plan_drivers`]).
fn install_drivers(
    variants: &[&'static DriverVariant],
    options: DriverAddOptions,
    printers_connected: bool,
) -> DriverOutcome {
    let mut lines = Vec::new();
    let mut steps = DriverSteps {
        variants,
        options,
        printers_connected,
        refused: false,
    };
    match run_plan(&mut steps, false, &mut lines) {
        RunOutcome::Applied(outcome) => outcome,
        RunOutcome::PlanFailed | RunOutcome::Checked => DriverOutcome {
            error: Some(failures_text(&lines)),
            refused: steps.refused,
            ..DriverOutcome::default()
        },
    }
}

/// Run every check the installer makes before it changes anything, for the
/// driver variants of `printers`, and render the `CHECK ...` lines.
/// Returns the report and whether it passed. Writes nothing and calls no
/// API that changes the spooler.
pub fn check_only(printers: &[UsbPrinter], options: DriverAddOptions) -> (String, bool) {
    let mut lines = Vec::new();
    let variants = driver_variants_for(printers);
    let names: Vec<&str> = variants.iter().map(|v| v.name).collect();
    lines.push(CheckLine::pass(
        "driver variants",
        &if names.is_empty() {
            "none, no driver fits the connected printers".to_string()
        } else {
            names.join(", ")
        },
    ));
    let mut steps = DriverSteps {
        variants: &variants,
        options,
        printers_connected: !handled_printers(printers).is_empty(),
        refused: false,
    };
    let outcome = run_plan(&mut steps, true, &mut lines);
    debug_assert!(matches!(outcome, RunOutcome::Checked));
    program_file_lines(&mut lines);
    // The installation does not depend on the lines from here on.
    let needed = std::mem::take(&mut lines);
    // The settings store root, read only: the same trust verdict every
    // writer of the store applies, against the live key. Nothing is created.
    let store = format!(r"store HKLM\{}", rongta_monreg::STORE_KEY);
    lines.push(match rongta_monreg::registry::store_root_report() {
        Ok(None) => CheckLine::pass(
            &store,
            "absent (created with STORE_SDDL when USB IDs are opted in)",
        ),
        Ok(Some((true, sddl))) => CheckLine::pass(&store, &format!("trusted, {sddl}")),
        Ok(Some((false, sddl))) => CheckLine::fail(
            &store,
            &format!("NOT trusted (owner or a writer other than SYSTEM, Administrators, TrustedInstaller), {sddl}"),
        ),
        Err(e) => CheckLine::from_error(&store, &e.to_string()),
    });
    if let Err(e) = rongta_usb::read_opted_in_usb_ids() {
        lines.push(CheckLine::fail("allowed USB IDs", &format!("{e}. {}", e.advice())));
    }
    // The old port monitor's store, read only, without following links.
    let old = format!(r"old store HKLM\{}\Ports", rongta_monreg::STORE_KEY);
    lines.push(match rongta_monreg::registry::legacy_ports_report() {
        Ok(None) => CheckLine::pass(&old, "absent"),
        Ok(Some(records)) => CheckLine::pass(
            &old,
            &format!("present, install removes it (records: {})", records.join(", ")),
        ),
        Err(e) => CheckLine::skipped(&old, &format!("The store could not be read ({e}).")),
    });
    let monitor = format!(r"monitor store HKLM\{}\Ports", rongta_monreg::MONITOR_KEY);
    lines.push(match registry::monitor_secrets_report() {
        Ok(None) => CheckLine::pass(&monitor, "The monitor store is absent."),
        Ok(Some(0)) => CheckLine::pass(&monitor, "The monitor store holds no Wi-Fi key."),
        Ok(Some(1)) => CheckLine::pass(&monitor, "One record holds a Wi-Fi key that install removes."),
        Ok(Some(n)) => CheckLine::pass(
            &monitor,
            &format!("{n} records hold Wi-Fi keys that install removes."),
        ),
        Err(e) => CheckLine::skipped(&monitor, &format!("The store could not be read ({e}).")),
    });
    render_check_report(&needed, &lines)
}

/// The printers with a USB ID this tool handles. When the list of allowed IDs
/// is not used, only Rongta's own count, and the callers report the reason.
fn handled_printers(printers: &[UsbPrinter]) -> Vec<&UsbPrinter> {
    let handled_ids = rongta_usb::opted_in_usb_ids();
    printers
        .iter()
        .filter(|p| rongta_usb::usb_ids::is_handled(p.vid, p.pid, &handled_ids))
        .collect()
}

/// The driver variants for the connected printers this tool handles; with
/// none connected, all (see [`variants_for`]).
pub fn driver_variants_for(printers: &[UsbPrinter]) -> Vec<&'static DriverVariant> {
    variants_for(handled_printers(printers))
}

struct DriverSteps<'a> {
    variants: &'a [&'static DriverVariant],
    options: DriverAddOptions,
    /// See [`plan_drivers`].
    printers_connected: bool,
    /// The plan failed because of an installed driver.
    refused: bool,
}

impl PlanApply for DriverSteps<'_> {
    type Plan = DriverPlan;
    type Applied = DriverOutcome;

    fn plan(&mut self, lines: &mut Vec<CheckLine>) -> Option<DriverPlan> {
        plan_drivers(
            self.variants,
            self.options,
            self.printers_connected,
            &mut self.refused,
            lines,
        )
    }

    fn apply(&mut self, plan: DriverPlan) -> DriverOutcome {
        apply_drivers(plan)
    }
}

/// Everything [`apply_drivers`] needs, decided by [`plan_drivers`].
struct DriverPlan {
    machine: Machine,
    driver_dir: PathBuf,
    version3: PathBuf,
    spooler: Vec<String>,
    common: Vec<DriverFile>,
    ui_sha256: Option<[u8; 32]>,
    variants: Vec<VariantPlan>,
    kept_drivers: Vec<String>,
    /// About the drivers kept or left alone.
    warnings: Vec<String>,
}

struct VariantPlan {
    variant: &'static DriverVariant,
    names: DriverFileNames,
    own: Vec<DriverFile>,
    placements: Vec<(String, Placement)>,
}

/// SHA-256 of the file at `path` (no link followed).
fn file_sha(path: &Path) -> Result<[u8; 32], String> {
    let file = open_existing(path, FILE_GENERIC_READ)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(sha256(&read_all(&file, path)?))
}

/// The placement of one driver file and the SHA-256 that would be passed
/// for it. Read-only.
fn plan_placement(
    driver_dir: &Path,
    version3: &Path,
    file: &DriverFile,
) -> Result<(Placement, [u8; 32], String), String> {
    let path = driver_dir.join(&file.name);
    let found = inspect(&path, file)?;
    // Looked up whenever a UniDrv name is taken here, also by a Microsoft
    // copy: a verified version-3 copy is then passed by full path (c).
    let version3_microsoft = match (&found, file.kind) {
        (Found::Present { .. }, FileKind::MicrosoftUniDrv) => {
            matches!(microsoft_file_at(&version3.join(&file.name))?, Some((true, _)))
        }
        _ => false,
    };
    let placement = decide_placement(
        &driver_dir.display().to_string(),
        &file.name,
        file.kind,
        &found,
        version3_microsoft,
    );
    let passed = match &placement {
        Placement::UseInPlace => file_sha(&path)?,
        Placement::UseVersion3Path => file_sha(&version3.join(&file.name))?,
        Placement::CopyIn | Placement::Refuse(_) => file.sha256,
    };
    let detail = match &found {
        Found::Absent => format!("{} is free", path.display()),
        Found::Present {
            microsoft,
            signer,
            same_bytes,
            ..
        } => format!(
            "{} exists (signer {}, Microsoft {}, same bytes as ours {})",
            path.display(),
            signer_text(signer.as_deref()),
            microsoft,
            same_bytes
        ),
    };
    Ok((placement, passed, detail))
}

/// Read the version-3 file through one handle so the security and content
/// checks apply to the same file.
fn version3_state(
    version3: &Path,
    name: &str,
    kind: FileKind,
    machine: Machine,
    spooler: &[String],
) -> Result<Version3State, String> {
    let path = version3.join(name);
    let handle = match open_existing_patiently(&path, FILE_GENERIC_READ) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Version3State::Absent),
        Err(e) => return Err(format!("cannot check {}: {e}", path.display())),
        Ok(handle) => handle,
    };
    check_spooler_object(&handle, &path, spooler)?;
    let bytes = read_all(&handle, &path)?;
    if crate::driver_files::is_pe_name(name) {
        check_pe_machine(&mut io::Cursor::new(&bytes), machine)
            .map_err(|e| format!("{} cannot be used: {e}", path.display()))?;
    }
    let sha256 = sha256(&bytes);
    let signature = match kind {
        FileKind::MicrosoftUniDrv => signature_of(&handle, &path)?,
        FileKind::Ours => Signature::none(),
    };
    Ok(Version3State::Present {
        microsoft: signature.microsoft,
        signer: signature.signer,
        sha256,
    })
}

/// Judge the registered driver `info` of `list` against this version's
/// driver `variant`. `plugin` is the hash of the package's UI plug-in, when it
/// was read. Read-only.
fn review_registered(
    list: &EnumBuffer,
    info: &DRIVER_INFO_3W,
    variant: &DriverVariant,
    (machine, version3, version3_text): (Machine, &Path, &str),
    spooler: &[String],
    plugin: Option<[u8; 32]>,
) -> DriverReview {
    let registered = match read_registration(list.bytes(), info) {
        Ok(registered) => registered,
        Err(e) => {
            return DriverReview::from_difference(Difference::new(DifferenceKind::Unverified, e))
        }
    };
    let config = GpdConfig::for_variant(variant);
    let (gpd, ini) = (config.file_name(), config.ini_file_name());
    let own = OwnFiles {
        gpd: (&gpd, sha256(generate_gpd(&config).as_bytes())),
        ini: (&ini, sha256(generate_ini().as_bytes())),
        plugin,
    };
    // Only this project's file names reach the file system, because
    // registered paths may point outside the driver folder.
    review_driver(
        &registered,
        (variant.name, machine.environment(), version3_text),
        &own,
        PUBLISHED_GPDS,
        |name, kind| version3_state(version3, name, kind, machine, spooler),
    )
}

/// How to repair the shared files among the differences of `review`.
fn repairs_for(review: &DriverReview, machine: Machine, version3: &Path) -> Vec<String> {
    review
        .differences()
        .iter()
        .filter_map(|difference| match &difference.kind {
            DifferenceKind::UniDrvFile { name } => {
                Some(unidrv_repair_here(machine, version3, name))
            }
            _ => None,
        })
        .collect()
}

/// Names of the local queues that use driver `name`.
fn queues_using(printers: &[LocalPrinter], name: &str) -> Vec<String> {
    printers
        .iter()
        .filter(|q| q.driver.eq_ignore_ascii_case(name))
        .map(|q| q.name.clone())
        .collect()
}

/// Every installed "Rongta Receipt" driver of this Windows architecture: how
/// it compares with the one this version installs, and the queues that use it.
///
/// Read-only. What this account may not read is reported as a difference of
/// kind [`DifferenceKind::Unverified`], not as an error.
pub fn installed_rongta_drivers() -> Result<Vec<InstalledDriver>, String> {
    let machine = check_architecture()?;
    let list = installed_drivers(machine)?;
    // SAFETY: The driver enumeration uses level 3.
    let drivers = unsafe { list.entries::<DRIVER_INFO_3W>() };
    let version3 = printer_driver_dir(machine)?.join("3");
    let version3_text = version3
        .to_str()
        .ok_or("The version-3 path contains invalid Unicode.")?;
    let spooler = spooler_sids();
    let printers = enum_local_printers()?;
    let mut found = Vec::new();
    for info in drivers {
        let Some(name) = string_in_buffer(list.bytes(), info.pName) else {
            continue;
        };
        let Some(variant) = DRIVER_VARIANTS
            .iter()
            .find(|v| driver_name_matches(&name, v.name))
        else {
            continue;
        };
        let folder = (machine, version3.as_path(), version3_text);
        found.push(InstalledDriver {
            queues: queues_using(&printers, &name),
            review: review_registered(&list, info, variant, folder, &spooler, None),
            name,
        });
    }
    Ok(found)
}

/// Check existing registrations before looking for sources or planning
/// file placement because only missing variants need an add.
///
/// Without a connected printer (`printers_connected` false) the variants are
/// only a precaution, so an installed one that differs is left alone with a
/// warning when no queue uses it. `refused` is set when an installed driver
/// fails the plan.
fn plan_drivers(
    variants: &[&'static DriverVariant],
    options: DriverAddOptions,
    printers_connected: bool,
    refused: &mut bool,
    lines: &mut Vec<CheckLine>,
) -> Option<DriverPlan> {
    let machine = match check_architecture() {
        Ok(machine) => {
            lines.push(CheckLine::pass("architecture", machine.environment()));
            machine
        }
        Err(e) => {
            lines.push(CheckLine::fail("architecture", &e));
            return None;
        }
    };
    let list = match installed_drivers(machine) {
        Ok(list) => list,
        Err(e) => {
            lines.push(CheckLine::fail("existing drivers", &e));
            return None;
        }
    };
    // SAFETY: The driver enumeration uses level 3.
    let drivers = unsafe { list.entries::<DRIVER_INFO_3W>() };
    let driver_dir = match printer_driver_dir(machine) {
        Ok(dir) => dir,
        Err(e) => {
            lines.push(CheckLine::fail("driver folder", &e));
            return None;
        }
    };
    let version3 = driver_dir.join("3");
    let spooler = spooler_sids();
    lines.push(CheckLine::pass("spooler SIDs", &spooler.join(", ")));
    for dir in [&driver_dir, &version3] {
        let check = format!("owner and DACL {}", dir.display());
        if *dir == version3
            && fs::symlink_metadata(dir).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            lines.push(CheckLine::pass(&check, "absent"));
            continue;
        }
        match open_dir_no_follow(dir).and_then(|h| check_spooler_object(&h, dir, &spooler)) {
            Ok(()) => lines.push(CheckLine::pass(
                &check,
                "owner and writers are only SYSTEM, Administrators, TrustedInstaller and the \
                 spooler",
            )),
            Err(e) => lines.push(CheckLine::from_error(&check, &e)),
        }
    }
    let mut ui_sha256 = None;
    let mut plugin = None;
    if options.include_ui_plugin {
        let read = (|| -> Result<DriverFile, String> {
            // Windows loads this DLL into other programs, so it must pass the
            // same owner and permission checks as the program files.
            let payload = open_payload(&locate_payload(OEM_UI_DLL)?)?;
            let path = &payload.path;
            let bytes = read_all(&payload.file, path)?;
            check_pe_machine(&mut io::Cursor::new(&bytes), machine)
                .map_err(|e| format!("{} cannot be installed: {e}", path.display()))?;
            DriverFile::new(OEM_UI_DLL, FileKind::Ours, bytes)
        })();
        match read {
            Ok(file) => {
                ui_sha256 = Some(file.sha256);
                lines.push(CheckLine::pass("UI plug-in", &hash_prefix(&file.sha256)));
                plugin = Some(file);
            }
            Err(e) => lines.push(CheckLine::from_error("UI plug-in", &e)),
        }
    }
    let Some(version3_text) = version3.to_str() else {
        lines.push(CheckLine::fail("driver folder", "The version-3 path contains invalid Unicode."));
        return None;
    };
    let mut kept_drivers = Vec::new();
    let mut warnings = Vec::new();
    let mut missing = Vec::new();
    for variant in variants.iter().copied() {
        let (names, own) = match variant_files(variant, options.include_ui_plugin) {
            Ok(files) => files,
            Err(e) => {
                lines.push(CheckLine::fail(variant.name, &e));
                continue;
            }
        };
        let mut matches = drivers.iter().filter(|info| {
            string_in_buffer(list.bytes(), info.pName)
                .is_some_and(|name| driver_name_matches(&name, variant.name))
        });
        let Some(info) = matches.next() else {
            missing.push((variant, names, own));
            continue;
        };
        let review = if matches.next().is_some() {
            DriverReview::from_difference(Difference::new(
                DifferenceKind::Registration,
                "Several drivers have this name.",
            ))
        } else {
            let folder = (machine, version3.as_path(), version3_text);
            review_registered(&list, info, variant, folder, &spooler, ui_sha256)
        };
        if review.is_usable() {
            let notes = review.keep_warnings(variant.name, options.include_ui_plugin);
            lines.push(CheckLine::pass(
                variant.name,
                &std::iter::once("The driver is already installed and will be kept.".to_string())
                    .chain(notes.iter().cloned())
                    .collect::<Vec<_>>()
                    .join(" "),
            ));
            warnings.extend(notes);
            kept_drivers.push(variant.name.to_string());
            continue;
        }
        let repairs = repairs_for(&review, machine, &version3);
        let queues = enum_local_printers()
            .ok()
            .map(|printers| queues_using(&printers, variant.name));
        if !printers_connected && queues.as_ref().is_some_and(Vec::is_empty) {
            let text = review.unused_warning(variant.name, &repairs);
            lines.push(CheckLine::pass(variant.name, &text));
            warnings.push(text);
            continue;
        }
        *refused = true;
        lines.push(CheckLine::fail(
            variant.name,
            &review.refusal(queues.as_deref(), &repairs),
        ));
    }
    let mut common = Vec::new();
    if !missing.is_empty() {
        // Staged UniDrv files replace the shared copies at the next reboot,
        // so the installer must wait before adding a driver.
        let staged_dir = version3.join("New");
        let staged: Vec<&str> = UNIDRV_FILES
            .iter()
            .copied()
            .filter(|name| fs::symlink_metadata(staged_dir.join(name)).is_ok())
            .collect();
        lines.push(crate::driver_files::staged_unidrv_check(&staged));
        common = microsoft_unidrv_sources(machine, &version3, lines).ok()?;
        common.extend(plugin);
    }
    let mut variant_plans = Vec::new();
    for (variant, names, own) in missing {
        let mut placements = Vec::new();
        for file in common.iter().chain(own.iter()) {
            let check = format!("{} {}", variant.name, file.name);
            let (placement, passed, detail) =
                match plan_placement(&driver_dir, &version3, file) {
                    Ok(planned) => planned,
                    Err(e) => {
                        lines.push(CheckLine::from_error(&check, &e));
                        continue;
                    }
                };
            lines.push(match &placement {
                Placement::Refuse(reason) => CheckLine::fail(&check, reason),
                other => CheckLine::pass(
                    &check,
                    &format!(
                        "{}; {detail}; passes SHA-256 {}",
                        placement_text(other),
                        hash_prefix(&passed)
                    ),
                ),
            });
            let v3_check = format!("{check} version-3 precheck");
            match version3_state(&version3, &file.name, file.kind, machine, &spooler) {
                Ok(state) => {
                    let state_text = match &state {
                        Version3State::Absent => "absent".to_string(),
                        Version3State::Present { microsoft, sha256, .. } => format!(
                            "present, Microsoft {microsoft}, SHA-256 {}",
                            hash_prefix(sha256)
                        ),
                    };
                    lines.push(
                        match version3_precheck(version3_text, &file.name, file.kind, &state, &passed)
                        {
                            Ok(()) => CheckLine::pass(&v3_check, &state_text),
                            Err(e) => CheckLine::fail(&v3_check, &e),
                        },
                    );
                }
                Err(e) => lines.push(CheckLine::from_error(&v3_check, &e)),
            }
            placements.push((file.name.clone(), placement));
        }
        variant_plans.push(VariantPlan {
            variant,
            names,
            own,
            placements,
        });
    }
    Some(DriverPlan {
        machine,
        driver_dir,
        version3,
        spooler,
        common,
        ui_sha256,
        variants: variant_plans,
        kept_drivers,
        warnings,
    })
}

/// Where and how the drivers are added.
struct Target<'a> {
    machine: Machine,
    driver_dir: &'a Path,
    version3: &'a Path,
    ui_sha256: Option<[u8; 32]>,
    /// The Print Spooler's service SIDs.
    spooler: Vec<String>,
}

/// Placement (c): a UniDrv name is taken in the shared driver directory
/// (another vendor's copy or a Microsoft copy), so this entry names the verified Microsoft file of the
/// version-3 folder by its full path instead of the bare name (tested on
/// Windows 11 26H2 with `AddPrinterDriverW`: the version-3 files stayed
/// unchanged).
fn version3_path_entry(target: &Target, name: &str) -> Result<Entry, String> {
    let path = target.version3.join(name);
    let text = path
        .to_str()
        .ok_or_else(|| format!("{} is not valid Unicode", path.display()))?
        .to_string();
    Ok(Entry {
        name: name.to_string(),
        path,
        text,
    })
}

/// The only step that changes anything: per variant, write the free names
/// (fail-if-exists), add the driver with `AddPrinterDriverW` through
/// [`add_and_check`] (which checks every file again), and delete the files
/// this run wrote (only if unchanged). Stops at the first driver that fails.
fn apply_drivers(plan: DriverPlan) -> DriverOutcome {
    let target = Target {
        machine: plan.machine,
        driver_dir: &plan.driver_dir,
        version3: &plan.version3,
        ui_sha256: plan.ui_sha256,
        spooler: plan.spooler.clone(),
    };
    let mut install = DriverInstall {
        kept_drivers: plan.kept_drivers,
        warnings: plan.warnings,
        ..DriverInstall::default()
    };
    let mut error = None;
    // Staged files that could not be deleted yet. The variants share the
    // UniDrv files, so the next one may need the same name.
    let mut left: Vec<Written> = Vec::new();
    for variant_plan in &plan.variants {
        let variant = variant_plan.variant;
        let files: Vec<&DriverFile> = plan.common.iter().chain(variant_plan.own.iter()).collect();
        let mut written: Vec<Written> = Vec::new();
        let result = (|| -> Result<Vec<String>, String> {
            let mut entries = Vec::new();
            for file in &files {
                let placement = variant_plan
                    .placements
                    .iter()
                    .find(|(name, _)| *name == file.name)
                    .map(|(_, placement)| placement)
                    .ok_or_else(|| format!("no plan for {}", file.name))?;
                let path = target.driver_dir.join(&file.name);
                let bare = Entry {
                    name: file.name.clone(),
                    path: path.clone(),
                    text: file.name.clone(),
                };
                match placement {
                    // `add_and_check` verifies the contents of either file.
                    Placement::CopyIn if left.contains(&(path.clone(), file.sha256)) => {
                        entries.push(bare);
                    }
                    Placement::CopyIn => {
                        create_new_file(&path, &file.bytes)?;
                        written.push((path, file.sha256));
                        entries.push(bare);
                    }
                    Placement::UseInPlace => entries.push(bare),
                    Placement::UseVersion3Path => {
                        entries.push(version3_path_entry(&target, &file.name)?)
                    }
                    Placement::Refuse(reason) => return Err(reason.clone()),
                }
            }
            add_and_check(&target, variant, &variant_plan.names, &entries, &files)
        })();
        left.extend(remove_all_written(written).into_iter().map(|(file, _)| file));
        match result {
            Ok(warnings) => {
                install.warnings.extend(warnings);
                install.drivers.push(variant.name.to_string());
            }
            Err(e) => {
                error = Some(e);
                break;
            }
        }
    }
    install
        .warnings
        .extend(remove_all_written(left).into_iter().map(|(_, error)| error));
    DriverOutcome {
        done: install,
        error,
        refused: false,
    }
}

// -- Program files ---------------------------------------------------------------------

/// The programs an installation copies, and whether it fails without them.
const PROGRAM_FILES: [(&str, bool); 3] =
    [(GUI_EXE, true), (OEM_UI_DLL, true), (TOOL_EXE, false)];

/// The checks that [`install_program_files`] makes before it copies a file,
/// one line for each. Read-only.
fn program_file_lines(lines: &mut Vec<CheckLine>) {
    let folders = check_architecture()
        .and_then(|machine| Ok((machine, exe_dir()?, install_dir()?)));
    let (machine, source_dir, target_dir) = match folders {
        Ok(folders) => folders,
        Err(e) => {
            lines.push(CheckLine::from_error("program files", &e));
            return;
        }
    };
    for (name, required) in PROGRAM_FILES {
        let check = format!("program file {name}");
        let source = source_dir.join(name);
        lines.push(if source.is_file() {
            let checked = open_payload(&source).and_then(|mut payload| {
                check_pe_machine(&mut payload.file, machine)
                    .map_err(|e| format!("{} cannot be installed: {e}", source.display()))
            });
            match checked {
                Ok(_) => CheckLine::pass(&check, &source.display().to_string()),
                Err(e) => CheckLine::from_error(&check, &e),
            }
        } else if !required || target_dir.join(name).is_file() {
            CheckLine::pass(&check, "not in this package, an installed copy stays")
        } else {
            CheckLine::fail(&check, &format!("{} is missing", source.display()))
        });
    }
}

/// Copy the GUI, the OEM UI DLL and the tool into `%ProgramFiles%\Wrongta`.
/// Nothing is written to the registry (the `ToolPath` value earlier
/// versions wrote under `HKLM\SOFTWARE\wrongta` was never read and is no
/// longer written; an existing one is left alone). Files are taken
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
        for (name, required) in PROGRAM_FILES {
            let source = source_dir.join(name);
            if !source.is_file() {
                // Not shipped next to the running program: an already
                // installed copy is still usable.
                let installed = target_dir.join(name).is_file();
                if required && !installed {
                    report
                        .errors
                        .push(format!("{} is missing", source.display()));
                }
                continue;
            }
            match install_payload(&source, &target_dir, name, machine) {
                Ok(FileUpdate::ReplacedInUse {
                    aside,
                    delete_scheduled,
                }) => {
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
                Ok(_) => {}
                Err(e) => report.errors.push(e),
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
    /// The queue was already there.
    pub kept: bool,
    pub warnings: Vec<String>,
}

/// Make sure a Windows print queue prints to the printer's USB port.
///
/// Keep an existing Rongta queue on this port to avoid creating a duplicate.
/// Installation leaves the ports of all existing queues unchanged.
///
/// Windows' USB port monitor supplies the port. The app stores settings in
/// the user's INI files. [`install_all_with`] handles any leftover registry
/// entries from earlier versions before it calls this function.
pub fn create_queue(printer: &UsbPrinter) -> Result<QueueResult, String> {
    check_architecture()?;
    // `port` is the printer's name in this project (the `--port` selector).
    // The queue prints to `usb_port`, the port of Windows' own USB port
    // monitor.
    let port = printer.port_name.as_str();
    if !rongta_monreg::is_valid_port_name(port) {
        return Err(format!("invalid port name {port:?}"));
    }
    let usb_port = match printer.usb_port.as_deref() {
        Some(usb) if rongta_monreg::is_valid_usb_port(usb) => usb,
        _ => {
            return Err(format!(
                "Windows has not given the printer {port} a USB printer port (USB001, ...) yet; \
                 check in Device Manager that it uses the \"USB Printing Support\" driver, then \
                 run install again"
            ))
        }
    };
    let mut result = QueueResult::default();
    let existing = enum_local_printers()?;
    // A queue that Windows is deleting takes no jobs, so it does not count. Its
    // name stays taken until it is gone, so the new queue gets another one.
    let (dying, usable): (Vec<_>, Vec<_>) =
        existing.iter().partition(|q| is_pending_deletion(q.status));
    result.warnings.extend(
        dying
            .into_iter()
            .filter(|q| q.info().rongta && q.info().uses_port(usb_port))
            .map(|q| format!("{} It was not used for the printer on {usb_port}.", q.pending().describe())),
    );
    let infos: Vec<QueueInfo> = usable.into_iter().map(LocalPrinter::info).collect();
    if let QueuePlan::Keep { queue } = plan_usb_queue(&infos, usb_port) {
        result.warnings.push(format!(
            "The installer kept queue {queue:?} because it already prints to {usb_port}."
        ));
        result.warnings.extend(
            existing
                .iter()
                .find(|q| q.name == queue)
                .and_then(|q| kept_queue_driver_warning(&queue, &q.driver, printer)),
        );
        result.name = queue;
        result.kept = true;
        return Ok(result);
    }

    let names: Vec<String> = existing.into_iter().map(|q| q.name).collect();
    let name = unique_queue_name(&queue_name(printer), &names);
    let variant = DriverVariant::for_model(&model_for_printer(printer));
    let mut name_w = to_wide(&name);
    let mut port_w = to_wide(usb_port);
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
    result.warnings.extend(unknown_model_warning(&name, printer));
    result.name = name;
    Ok(result)
}

/// Send `data` to the local queue `queue` as one RAW print job named
/// `document`. Prints on paper: call only after the user confirmed this
/// exact print and the queue it goes to.
pub fn print_raw(queue: &str, document: &str, data: &[u8]) -> Result<(), String> {
    use windows_sys::Win32::Graphics::Printing::{
        AbortPrinter, EndDocPrinter, EndPagePrinter, StartDocPrinterW, StartPagePrinter, WritePrinter,
        DOC_INFO_1W,
    };
    let len = u32::try_from(data.len()).map_err(|_| "print data too large".to_string())?;
    let name_w = to_wide(queue);
    let mut handle = PRINTER_HANDLE::default();
    // SAFETY: NUL-terminated name, valid out pointer, default access.
    if unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, null()) } == 0 {
        return Err(error_text(&format!("OpenPrinter({queue})"), last_error()));
    }
    let close = |handle: PRINTER_HANDLE| {
        // SAFETY: `handle` came from OpenPrinterW and is closed once.
        unsafe { ClosePrinter(handle) };
    };
    let mut doc_w = to_wide(document);
    let mut datatype_w = to_wide("RAW");
    let info = DOC_INFO_1W {
        pDocName: doc_w.as_mut_ptr(),
        pOutputFile: null_mut(),
        pDatatype: datatype_w.as_mut_ptr(),
    };
    // SAFETY: open handle, level 1 with a DOC_INFO_1W that outlives the call.
    let job = unsafe { StartDocPrinterW(handle, 1, &info) };
    if job == 0 {
        let e = error_text(&format!("StartDocPrinter({queue})"), last_error());
        close(handle);
        return Err(e);
    }
    let failed = |step: &str| Err(error_text(&format!("{step}({queue})"), last_error()));
    let send = || -> Result<(), String> {
        // SAFETY: open handle with a started document.
        if unsafe { StartPagePrinter(handle) } == 0 {
            return failed("StartPagePrinter");
        }
        let mut written = 0u32;
        // SAFETY: as above; `data` holds `len` bytes.
        if unsafe { WritePrinter(handle, data.as_ptr().cast(), len, &mut written) } == 0 {
            return failed("WritePrinter");
        }
        if written != len {
            return Err(format!(
                "The Print Spooler took only {written} of {len} bytes for queue {queue:?}. The \
                 disk may be full."
            ));
        }
        // SAFETY: as above, with a started page.
        if unsafe { EndPagePrinter(handle) } == 0 {
            return failed("EndPagePrinter");
        }
        Ok(())
    };
    let mut result = send();
    if result.is_ok() {
        // SAFETY: open handle with a started document.
        if unsafe { EndDocPrinter(handle) } == 0 {
            result = failed("EndDocPrinter");
        }
    } else {
        // Ending the document would print the part that was written.
        // SAFETY: open handle with a started document.
        unsafe { AbortPrinter(handle) };
    }
    close(handle);
    result
}

/// This handle grants full access to the queue and closes on drop.
struct QueueHandle(PRINTER_HANDLE);

impl QueueHandle {
    fn open(name: &str) -> Result<Self, String> {
        let name_w = to_wide(name);
        let defaults = PRINTER_DEFAULTSW {
            pDatatype: null_mut(),
            pDevMode: null_mut(),
            // PRINTER_ALL_ACCESS includes the administrative rights for SetPrinterW
            // and the DELETE right required by DeletePrinter.
            DesiredAccess: PRINTER_ALL_ACCESS,
        };
        let mut handle = PRINTER_HANDLE::default();
        // SAFETY: NUL-terminated name and valid out/in pointers.
        if unsafe { OpenPrinterW(name_w.as_ptr(), &mut handle, &defaults) } == 0 {
            let code = last_error();
            return Err(error_text(&format!("OpenPrinter({name})"), code));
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

/// Check whether the spooler lists a valid USB port.
pub fn spooler_lists_usb_port(port: &str) -> Result<bool, String> {
    if !rongta_monreg::is_valid_usb_port(port) {
        return Ok(false);
    }
    spooler_lists_port(port)
        .map_err(|e| format!("The Print Spooler could not list its ports ({e})."))
}

/// Move a local queue only if its driver and current port still match the request.
pub fn move_queue_to_usb_port(
    name: &str,
    expected_port: &str,
    printer: &UsbPrinter,
) -> Result<(), String> {
    check_architecture()?;
    // Restrict OpenPrinterW to a name returned by local enumeration because it
    // also accepts remote printer paths and special server names.
    if !enum_local_printers()?.iter().any(|q| q.name == name) {
        return Err(format!("The local queue {name:?} was not found."));
    }
    let listed = match printer.usb_port.as_deref() {
        Some(port) => spooler_lists_usb_port(port)?,
        None => false,
    };
    let queue = QueueHandle::open(name)?;
    let current = EnumBuffer::fill(|buf, size, needed, returned| {
        *returned = 1;
        // SAFETY: The buffer is null for a size query or writable for size bytes.
        unsafe { GetPrinterW(queue.0, 2, buf, size, needed) }
    })
    .map_err(|e| format!("Windows could not read queue {name:?} ({e})."))?;
    // SAFETY: GetPrinterW at level 2 returns one PRINTER_INFO_2W.
    let info = unsafe { current.entries::<PRINTER_INFO_2W>() }
        .first()
        .ok_or_else(|| format!("Windows returned no details for queue {name:?}."))?;
    let bytes = current.bytes();
    if string_in_buffer(bytes, info.pPrinterName).as_deref() != Some(name) {
        return Err("The queue name changed before the move.".into());
    }
    if is_pending_deletion(info.Status) {
        return Err("Windows is deleting this queue.".into());
    }
    let local = LocalPrinter {
        name: name.to_string(),
        ports: string_in_buffer(bytes, info.pPortName).unwrap_or_default(),
        driver: string_in_buffer(bytes, info.pDriverName).unwrap_or_default(),
        status: info.Status,
        attributes: info.Attributes,
        jobs: info.cJobs,
    };
    let port = check_queue_move(&local.info(), &local.driver, expected_port, printer, listed)?;
    set_queue_ports(&queue, name, expected_port, port)
}

/// Recheck the port on the same handle and preserve the attributes and timeouts.
fn set_queue_ports(
    queue: &QueueHandle,
    name: &str,
    expected_port: &str,
    ports: &str,
) -> Result<(), String> {
    let current = EnumBuffer::fill(|buf, size, needed, returned| {
        *returned = 1;
        // SAFETY: `buf` is null with size 0 or writable for `size` bytes.
        unsafe { GetPrinterW(queue.0, 5, buf, size, needed) }
    })
    .map_err(|e| format!("Windows could not read queue {name:?} ({e})."))?;
    // SAFETY: level 5 fills one PRINTER_INFO_5W.
    let Some(info) = (unsafe { current.entries::<PRINTER_INFO_5W>() })
        .first()
        .copied()
    else {
        return Err(format!("Windows returned no details for queue {name:?}."));
    };
    if string_in_buffer(current.bytes(), info.pPortName).as_deref() != Some(expected_port)
        || string_in_buffer(current.bytes(), info.pPrinterName).as_deref() != Some(name)
    {
        return Err("The queue name or port changed before the move.".into());
    }
    let mut name_w = to_wide(name);
    let mut ports_w = to_wide(ports);
    let updated = PRINTER_INFO_5W {
        pPrinterName: name_w.as_mut_ptr(),
        pPortName: ports_w.as_mut_ptr(),
        ..info
    };
    // SAFETY: The handle has administrative access and both terminated strings
    // remain alive for the call.
    let ok = unsafe { SetPrinterW(queue.0, 5, (&updated as *const PRINTER_INFO_5W).cast(), 0) };
    if ok == 0 {
        let code = last_error();
        return Err(format!("{}.", error_text(&format!("SetPrinter({name:?})"), code)));
    }
    Ok(())
}

/// Include every local driver because any queue can occupy a destination port.
pub fn list_local_queues_with_drivers() -> Result<Vec<(QueueInfo, String)>, String> {
    Ok(enum_local_printers()?
        .into_iter()
        .map(|q| (q.info(), q.driver))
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

/// Every queue of the Rongta drivers as Windows lists it now: its current
/// name and its ports. Read fresh on every call, so a queue renamed in
/// Windows shows its new name. Match a queue to a printer with
/// [`crate::queues::queues_of_printer`] (by port, never by name).
pub fn list_queue_infos() -> Result<Vec<QueueInfo>, String> {
    Ok(enum_local_printers()?
        .iter()
        .map(LocalPrinter::info)
        .filter(|q| q.rongta)
        .collect())
}

/// List queues whose USB port could not be matched to a connected printer.
pub fn list_unmatched_usb_queues() -> Result<Vec<QueueInfo>, String> {
    let ports = crate::usb_ports::connected_ports()
        .map_err(|e| format!("Windows could not list the connected USB printers ({e})."))?;
    // Moving a queue that Windows is deleting would not bring it back.
    let queues: Vec<QueueInfo> = enum_local_printers()?
        .iter()
        .filter(|q| !is_pending_deletion(q.status))
        .map(LocalPrinter::info)
        .collect();
    Ok(unmatched_usb_queues(&queues, &ports))
}

/// Delete one queue. An error also means that Windows accepted the deletion
/// but still lists the queue, because it holds jobs or a program has it open.
pub fn remove_queue(name: &str) -> Result<(), String> {
    match delete_queue(name)? {
        None => Ok(()),
        Some(pending) => Err(pending.describe()),
    }
}

/// Delete one queue. Returns it if Windows still lists it after a moment.
fn delete_queue(name: &str) -> Result<Option<PendingQueue>, String> {
    let find = || {
        enum_local_printers()
            .ok()?
            .into_iter()
            .find(|q| q.name == name)
    };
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
        return Err(find()
            .and_then(|q| delete_refused_by_jobs(name, delete_error, q.status, q.jobs))
            .unwrap_or_else(|| error_text(&format!("DeletePrinter({name})"), delete_error)));
    }
    if !closed {
        return Err(format!(
            "queue {name} was deleted, but {}",
            error_text("ClosePrinter", close_error)
        ));
    }
    // DeletePrinter succeeds for a queue with jobs too: it is only marked then.
    // Without a list to look at, trust the success.
    let mut left = find();
    for _ in 0..8 {
        if left.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        left = find();
    }
    Ok(left.map(|q| q.pending()))
}

/// Delete every Rongta queue of this PC and report what became of each one.
/// Fails only when nothing was attempted. No print job is cancelled, so a
/// queue with jobs stays listed until they are gone. The printers of Remote
/// Desktop clients are left alone.
pub fn remove_rongta_queues() -> Result<QueueRemovals, String> {
    let _uninterrupted = crate::interrupt::Guard::new();
    let _lock = InstallerLock::acquire()?;
    let mut report = QueueRemovals::default();
    for queue in enum_local_printers()? {
        if !is_rongta_driver(&queue.driver) {
            continue;
        }
        if is_redirected_queue(&queue.ports, queue.attributes) {
            report.redirected.push(queue.name);
            continue;
        }
        match delete_queue(&queue.name) {
            Ok(None) => report.removed.push(queue.name),
            Ok(Some(pending)) => report.pending.push(pending),
            Err(e) => report.failed.push(e),
        }
    }
    Ok(report)
}

/// [`remove_rongta_queues`] as one list of removed queues. When a queue is
/// left, the error lists both the removed and the remaining ones.
pub fn remove_all_queues() -> Result<Vec<String>, String> {
    let report = remove_rongta_queues()?;
    if report.complete() {
        return Ok(report.removed);
    }
    let left: Vec<String> = report
        .pending
        .iter()
        .map(PendingQueue::describe)
        .chain(report.failed)
        .collect();
    Err(format!(
        "removed {} queue(s){}{}; not finished: {}",
        report.removed.len(),
        if report.removed.is_empty() { "" } else { ": " },
        report.removed.join(", "),
        left.join("; ")
    ))
}

// -- Everything ----------------------------------------------------------------------------

/// Install the program files, all driver variants and one
/// queue per printer.
///
/// No port monitor is installed: each queue prints to the port Windows'
/// own USB port monitor gave the printer (see [`create_queue`]).
///
/// For a program that does not ask about the serial numbers itself: the report
/// explains printers that Windows cannot tell apart.
pub fn install_all(printers: &[UsbPrinter]) -> InstallReport {
    let mut report = install_all_with_options(printers, &InstallOptions::default());
    if !report.queues.is_empty() {
        report.warnings.extend(
            crate::serials::check_serials(printers)
                .iter()
                .map(serial_warning),
        );
    }
    report
}

/// Explain `check` to somebody who cannot answer a question about it.
fn serial_warning(check: &SerialCheck) -> String {
    let set = check.revision.is_some_and(|revision| {
        crate::usbflags::ignore_serial_is_set(check.vid, check.pid, revision).unwrap_or(false)
    });
    if set {
        return explain_with_flag(check, SerialFlag::Set);
    }
    let mut text = explain_with_flag(check, SerialFlag::NotSet);
    if check.flag_would_help && check.revision.is_some() {
        text.push_str("`wrongta-tool install`, run as administrator, offers to set it.\n");
    }
    text
}

/// [`install_all_with_options`] with the driver-add options only
/// (`wrongta-tool install --ui-plugin` adds the UI plug-in to the driver).
pub fn install_all_with(printers: &[UsbPrinter], options: DriverAddOptions) -> InstallReport {
    let options = InstallOptions {
        driver: options,
        ..InstallOptions::default()
    };
    install_all_with_options(printers, &options)
}

/// [`install_all`] with explicit options. It does not mention serial numbers:
/// the caller checks them before (see [`crate::serials::check_serials`]) and
/// asks if it may ([`InstallOptions::may_ask`]).
pub fn install_all_with_options(
    printers: &[UsbPrinter],
    options: &InstallOptions,
) -> InstallReport {
    let mut report = run_installation(printers, options.driver);
    report.check_expected_printers(options);
    report
}

fn run_installation(printers: &[UsbPrinter], options: DriverAddOptions) -> InstallReport {
    // Ending the process here could skip the restore of shared driver files
    // or leave the Print Spooler stopped.
    let _uninterrupted = crate::interrupt::Guard::new();
    let mut report = InstallReport::default();
    let _lock = match InstallerLock::acquire() {
        Ok(lock) => lock,
        Err(e) => {
            report.errors.push(e);
            return report;
        }
    };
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
    let programs_copied = report.errors.is_empty();
    // Delete old plain-text Wi-Fi keys before checking drivers because a
    // driver from another version can still stop an upgrade.
    report.warnings.extend(rongta_monreg::monitor_secrets::install_messages(
        registry::remove_monitor_secrets(),
    ));
    // Queues print through Windows' own USB port monitor. This version
    // registers no port monitor, so none of its code loads in the spooler.
    // The monitor of an earlier version stays while queues can use it.
    // `monitor_registered` compares the DLL, so the monitor of the vendor's
    // driver, which has the same name, gives no warning.
    if monitor_registered().unwrap_or(false) {
        report.warnings.push(format!(
            "The port monitor \"{MONITOR_NAME}\" of an earlier Wrongta version is still \
             registered. The queues created now do not use it. Once no queue prints to a \
             \"RongtaUSB PORT:\" port, remove it with `wrongta-tool monitor uninstall` and \
             restart the Print Spooler."
        ));
    }
    match list_unmatched_usb_queues() {
        Ok(queues) => {
            for queue in queues {
                report.warnings.push(format!(
                    "Windows could not match queue {:?} on {} to a connected printer. \
                     Its printer may be switched off or may have been given another port.",
                    queue.name, queue.ports
                ));
            }
        }
        Err(e) => report.warnings.push(e),
    }
    // Said first, because the driver step below can end the installation.
    report.warnings.extend(crate::usb_opt_in::ignored_list_warning());
    // Only the driver variants of the connected printers this tool handles,
    // so a failure names the driver that matters. With none connected, all.
    let variants = driver_variants_for(printers);
    let DriverOutcome {
        done,
        error,
        refused,
    } = install_drivers(&variants, options, !handled_printers(printers).is_empty());
    report.driver_refused = refused;
    report.drivers = done.drivers;
    report.kept_drivers = done.kept_drivers;
    report.warnings.extend(done.warnings);
    if let Some(error) = error {
        report.errors.push(error);
        let dir = install_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_else(|_| r"%ProgramFiles%\Wrongta".to_string());
        let after = if programs_copied {
            format!(
                "after the installer copied the program files of version {} to {dir}",
                env!("CARGO_PKG_VERSION")
            )
        } else {
            format!("and not all program files could be copied to {dir}")
        };
        report.errors.push(format!(
            "The driver step failed {after}, so this run set up no queues.{}",
            if report.drivers.is_empty() {
                ""
            } else {
                " The drivers that this run added before the failure stay installed."
            }
        ));
        return report;
    }
    // Remove the HKLM\SOFTWARE\wrongta\Ports key that development builds
    // after v0.3.0 used for port records. Keep the store root and its USB ID
    // opt-in list. Since nothing uses the Ports key, report any removal
    // failure and continue installing.
    report.warnings.extend(rongta_monreg::legacy::install_messages(registry::remove_legacy_ports()));
    let opted_in = rongta_usb::opted_in_usb_ids();
    for printer in printers {
        if !rongta_usb::usb_ids::is_handled(printer.vid, printer.pid, &opted_in) {
            report.warnings.push(format!(
                "no queue for {:04X}:{:04X} at {}: not a printer model set up automatically",
                printer.vid, printer.pid, printer.instance
            ));
            continue;
        }
        if let Some(model) = unsupported_model(printer) {
            report.warnings.push(format!(
                "no queue for the {} at {}: it is an impact printer, and the Rongta Receipt \
                 drivers print only on thermal printers. Use Rongta's own driver for it. An \
                 existing queue was left alone",
                model.name, printer.instance
            ));
            continue;
        }
        match create_queue(printer) {
            Ok(queue) => {
                if queue.kept {
                    report.kept_queues.push(queue.name.clone());
                }
                report.queues.push(queue.name);
                report.warnings.extend(queue.warnings);
            }
            Err(e) => report.errors.push(e),
        }
    }
    report
}

#[cfg(test)]
mod on_windows {
    use super::*;
    use crate::secure_fs::testing::folder;

    #[test]
    fn only_an_unchanged_staged_file_is_deleted() {
        let Some(root) = folder() else { return };
        let path = root.0.join("staged");
        let hash = sha256(b"ours");
        create_new_file(&path, b"ours").unwrap();
        // Never over a file that is there already.
        assert!(create_new_file(&path, b"other").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"ours");
        assert!(remove_written(&path, &sha256(b"other")).is_err());
        assert!(path.exists());
        remove_written(&path, &hash).unwrap();
        assert!(!path.exists());
        // The spooler may have moved it away.
        remove_written(&path, &hash).unwrap();
    }

    #[test]
    fn a_changed_or_deleted_shared_file_is_restored() {
        let Some(root) = folder() else { return };
        let saved = [Saved {
            name: "UNIRES.DLL".into(),
            bytes: b"original".to_vec(),
            sha256: sha256(b"original"),
        }];
        let names = ["unires.dll".to_string()];
        let path = root.file("UNIRES.DLL", b"changed");
        for _ in 0..2 {
            let problems = restore_files(&root.0, &root.0, &saved, &names);
            assert!(problems.is_empty(), "{problems:?}");
            assert_eq!(fs::read(&path).unwrap(), b"original");
            fs::remove_file(&path).unwrap();
        }
        let other = ["UNIDRV.DLL".to_string()];
        let problems = restore_files(&root.0, &root.0, &saved, &other);
        assert!(problems[0].contains("not in the backup"), "{problems:?}");
    }

    #[test]
    fn a_file_held_for_a_moment_is_read_later() {
        let Some(root) = folder() else { return };
        let path = root.file("held", b"data");
        let writer = fs::OpenOptions::new().write(true).open(&path).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(500));
            drop(writer);
        });
        let names = ["held".to_string(), "none".to_string()];
        let now = files_now(&root.0, &names);
        release.join().unwrap();
        assert_eq!(now[0].1, FileNow::Hash(sha256(b"data")));
        assert_eq!(now[1].1, FileNow::Absent);
    }
}
