//! File-system helpers for the elevated installer.
//!
//! Every directory the installer writes to is either a system directory
//! (`System32`) or a directory below `%ProgramFiles%` that this module
//! creates (or re-secures) with an explicit, protected DACL:
//!
//! * `SYSTEM` and `Administrators`: full control,
//! * `Users` and `ALL APPLICATION PACKAGES`: read and execute only.
//!
//! An existing directory is only reused when it is not a reparse point and is
//! owned by `Administrators`, `SYSTEM`, `TrustedInstaller` or the installing
//! (elevated) user; its owner and DACL are then reset. Files are never
//! written in place: a new copy is written next to the target (so it
//! inherits the directory's DACL), given the `Administrators` owner and
//! renamed over it.
//!
//! The owner is always set to `Administrators` explicitly instead of taking
//! the token's default owner: with the "Default owner for objects created by
//! members of the Administrators group = Object creator" policy, that would
//! be the installing user, whose implicit owner rights (`WRITE_DAC`) make the
//! folder untrusted. The OEM UI (`rongta-ui`) refuses to launch the GUI from
//! a folder or exe not owned by `SYSTEM`, `Administrators` or
//! `TrustedInstaller`. A target that is in use (a loaded
//! DLL or a running exe) is first renamed aside and scheduled for deletion
//! at the next reboot.
//!
//! Every file is installed from one open handle: the source is opened once,
//! sharing only reading (so it cannot be written, renamed or deleted while
//! it is open), and the architecture check and the copy both read from that
//! handle. Payload files from the release package
//! ([`install_payload`]) and their folder must in addition be owned by and
//! writable only by `SYSTEM`, `Administrators` or `TrustedInstaller`.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION,
    ERROR_USER_MAPPED_FILE, HANDLE, HLOCAL,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    ConvertStringSidToSidW, GetNamedSecurityInfoW, GetSecurityInfo, SetNamedSecurityInfoW,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    AclSizeInformation, GetAce, GetAclInformation, LookupAccountNameW, ACE_HEADER,
    ACL_SIZE_INFORMATION,
};
use windows_sys::Win32::Security::{
    EqualSid, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation,
    IsWellKnownSid, TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid, ACL,
    DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, MoveFileExW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE,
    MOVEFILE_DELAY_UNTIL_REBOOT, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    READ_CONTROL,
};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

use crate::arch::{check_pe_machine, Machine};
use crate::sids::{describe_sid, with_spooler_sids};
use rongta_usb::trust;

/// Owner and DACL of installer-owned directories (see the module
/// documentation). `0x1200a9` is `FILE_GENERIC_READ | FILE_GENERIC_EXECUTE`.
const INSTALL_DIR_SDDL: &str =
    "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;AC)";

/// SID of the `NT SERVICE\TrustedInstaller` account.
const TRUSTED_INSTALLER_SID: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

/// NUL-terminated UTF-16 form of a path.
pub(crate) fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn last_os_error() -> io::Error {
    io::Error::last_os_error()
}

/// `%ProgramFiles%`, resolved through the shell's known-folder database
/// (never from environment variables, which the caller controls).
pub(crate) fn program_files_dir() -> Result<PathBuf, String> {
    let mut raw: *mut u16 = null_mut();
    // SAFETY: valid GUID pointer and out pointer; a null token means the
    // current user. On success `raw` is a NUL-terminated string allocated
    // with CoTaskMemAlloc, freed below on every path.
    let hr = unsafe {
        SHGetKnownFolderPath(
            &FOLDERID_ProgramFiles,
            KF_FLAG_DEFAULT as u32,
            null_mut(),
            &mut raw,
        )
    };
    if hr < 0 || raw.is_null() {
        if !raw.is_null() {
            // SAFETY: allocated by SHGetKnownFolderPath.
            unsafe { CoTaskMemFree(raw as *const _) };
        }
        return Err(format!(
            "cannot locate the Program Files folder (HRESULT 0x{:08X})",
            hr as u32
        ));
    }
    // SAFETY: `raw` is a valid NUL-terminated UTF-16 string.
    let path = unsafe {
        let mut len = 0usize;
        while *raw.add(len) != 0 {
            len += 1;
        }
        std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, len))
    };
    // SAFETY: allocated by SHGetKnownFolderPath and not used afterwards.
    unsafe { CoTaskMemFree(raw as *const _) };
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(format!(
            "the Program Files folder {} is not an absolute path",
            path.display()
        ));
    }
    Ok(path)
}

/// Memory returned by an API that must be released with `LocalFree`.
pub(crate) struct LocalBox(HLOCAL);

impl LocalBox {
    pub(crate) fn as_ptr(&self) -> *mut std::ffi::c_void {
        self.0
    }
}

impl Drop for LocalBox {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer was allocated with LocalAlloc by the API
            // that returned it and is freed exactly once.
            unsafe { LocalFree(self.0) };
        }
    }
}

/// The security descriptor for installer-owned directories.
fn install_dir_security() -> io::Result<LocalBox> {
    security_from_sddl(INSTALL_DIR_SDDL)
}

/// The security descriptor that `sddl` describes.
pub(crate) fn security_from_sddl(sddl: &str) -> io::Result<LocalBox> {
    let sddl = wide(sddl);
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: NUL-terminated SDDL and a valid out pointer; the descriptor
    // is owned by the returned LocalBox.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_os_error());
    }
    Ok(LocalBox(sd))
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Fail when `path` is a reparse point (symbolic link, junction, mount
/// point, ...). `NotFound` is passed through.
fn refuse_reparse_point(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if is_reparse_point(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a reparse point (link or junction)", path.display()),
        ));
    }
    Ok(meta)
}

/// Owner check for a directory that already exists.
fn owner_is_trusted(path: &Path) -> io::Result<bool> {
    let name = path_wide(path);
    let mut owner: PSID = null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: NUL-terminated path, valid out pointers; `owner` points into
    // `sd`, which is freed by the LocalBox after the last use of `owner`.
    let rc = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let _sd = LocalBox(sd);
    if owner.is_null() {
        return Ok(false);
    }
    // SAFETY: `owner` is a valid SID inside `sd`.
    unsafe {
        if IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(owner, WinLocalSystemSid) != 0
        {
            return Ok(true);
        }
        let ti_text = wide(TRUSTED_INSTALLER_SID);
        let mut ti: PSID = null_mut();
        if ConvertStringSidToSidW(ti_text.as_ptr(), &mut ti) != 0 {
            let _ti = LocalBox(ti);
            if EqualSid(owner, ti) != 0 {
                return Ok(true);
            }
        }
    }
    Ok(current_user_sid_equals(owner).unwrap_or(false))
}

/// True when `sid` is the user of the current process token (the elevated
/// administrator running the installer).
fn current_user_sid_equals(sid: PSID) -> io::Result<bool> {
    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: handle opened by OpenProcessToken, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }
    let mut handle: HANDLE = null_mut();
    // SAFETY: pseudo handle of the current process and a valid out pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) } == 0 {
        return Err(last_os_error());
    }
    let token = Token(handle);
    // 8-byte aligned buffer for TOKEN_USER and the SID that follows it.
    let mut buf = vec![0u64; 64];
    let mut needed = 0u32;
    // SAFETY: the buffer is writable for the given size; the result is a
    // TOKEN_USER whose SID pointer points into the buffer.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(last_os_error());
    }
    // SAFETY: GetTokenInformation(TokenUser) succeeded, so the buffer
    // starts with an initialized, suitably aligned TOKEN_USER.
    let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    // SAFETY: both SIDs are valid for the duration of the call.
    Ok(unsafe { EqualSid(user.User.Sid, sid) } != 0)
}

/// The owner SID (`Administrators`) inside the installer security
/// descriptor. The pointer is valid while `security` is alive.
fn installer_owner(security: &LocalBox) -> io::Result<PSID> {
    let mut owner: PSID = null_mut();
    let mut defaulted = 0;
    // SAFETY: valid security descriptor from install_dir_security; `owner`
    // points into it.
    let ok = unsafe { GetSecurityDescriptorOwner(security.0, &mut owner, &mut defaulted) };
    if ok == 0 {
        return Err(last_os_error());
    }
    if owner.is_null() {
        return Err(io::Error::other(
            "the installer security descriptor has no owner",
        ));
    }
    Ok(owner)
}

/// Make `Administrators` the owner of `path` (a file or directory).
///
/// The installer runs elevated (or as SYSTEM), whose token carries the
/// `Administrators` group with `SE_GROUP_OWNER`, so this needs no privilege.
pub(crate) fn set_owner_administrators(path: &Path) -> io::Result<()> {
    let security = install_dir_security()?;
    let owner = installer_owner(&security)?;
    let name = path_wide(path);
    // SAFETY: NUL-terminated path and a valid SID that lives in `security`
    // for the duration of the call.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            owner,
            null_mut(),
            null(),
            null(),
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Apply the installer owner and DACL (protected, so nothing is inherited
/// from the parent) to an existing directory; the DACL propagates to
/// everything below it.
fn reset_security(path: &Path, security: &LocalBox) -> io::Result<()> {
    let mut present = 0;
    let mut defaulted = 0;
    let mut dacl: *mut ACL = null_mut();
    // SAFETY: valid security descriptor from install_dir_security; `dacl`
    // points into it and is only used while `security` is alive.
    let ok =
        unsafe { GetSecurityDescriptorDacl(security.0, &mut present, &mut dacl, &mut defaulted) };
    if ok == 0 || present == 0 || dacl.is_null() {
        return Err(io::Error::other(
            "the installer security descriptor has no DACL",
        ));
    }
    let owner = installer_owner(security)?;
    let name = path_wide(path);
    // SAFETY: NUL-terminated path; the owner SID and the DACL live in
    // `security` for the duration of the call.
    let rc = unsafe {
        SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION
                | DACL_SECURITY_INFORMATION
                | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            null_mut(),
            dacl,
            null(),
        )
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    Ok(())
}

/// Create `path` with the installer DACL. Fails with `AlreadyExists` when
/// something already exists at `path`.
pub(crate) fn create_secure_dir(path: &Path) -> io::Result<()> {
    let security = install_dir_security()?;
    let attributes = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: security.0,
        bInheritHandle: 0,
    };
    let name = path_wide(path);
    // SAFETY: NUL-terminated path and valid security attributes.
    if unsafe { CreateDirectoryW(name.as_ptr(), &attributes) } == 0 {
        return Err(last_os_error());
    }
    Ok(())
}

/// Create `path` with the installer DACL, or verify and re-secure it when it
/// already exists. The parent directory must already be trusted.
pub(crate) fn ensure_secure_dir(path: &Path) -> Result<(), String> {
    match create_secure_dir(path) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("cannot create {}: {e}", path.display())),
    }
    let meta = refuse_reparse_point(path)
        .map_err(|e| format!("refusing to use {}: {e}", path.display()))?;
    if !meta.is_dir() {
        return Err(format!(
            "refusing to use {}: it exists and is not a directory",
            path.display()
        ));
    }
    match owner_is_trusted(path) {
        Ok(true) => {}
        Ok(false) => {
            return Err(format!(
                "refusing to use {}: it is not owned by Administrators or SYSTEM; \
                 remove it and run the installer again",
                path.display()
            ))
        }
        Err(e) => return Err(format!("cannot read the owner of {}: {e}", path.display())),
    }
    let security =
        install_dir_security().map_err(|e| format!("cannot build the folder DACL: {e}"))?;
    reset_security(path, &security).map_err(|e| format!("cannot secure {}: {e}", path.display()))
}

/// A name that is unique for this process and moment, used for temporary
/// and set-aside files: `<pid>-<nanoseconds>`.
pub(crate) fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}", std::process::id())
}

/// [`install_payload`] reports how it handled the target file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FileUpdate {
    /// The target did not exist and was created.
    Created,
    /// The target was replaced.
    Replaced,
    /// The target already had identical contents; nothing was written.
    Unchanged,
    /// The source is the target itself (running from the install folder).
    SameFile,
    /// The target was in use. It was renamed to `aside` and the new file put
    /// in its place; whatever has the old file loaded keeps using it until
    /// it restarts. `delete_scheduled` tells whether the old copy will be
    /// deleted at the next reboot.
    ReplacedInUse {
        aside: PathBuf,
        delete_scheduled: bool,
    },
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a
            .as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy()),
        _ => false,
    }
}

/// Compare the open source with the file at `b`, from the start of both.
fn same_contents(fa: &mut fs::File, b: &Path) -> io::Result<bool> {
    fa.rewind()?;
    let mut fb = fs::File::open(b)?;
    if fa.metadata()?.len() != fb.metadata()?.len() {
        return Ok(false);
    }
    let mut ba = vec![0u8; 64 * 1024];
    let mut bb = vec![0u8; 64 * 1024];
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

fn move_file(from: &Path, to: Option<&Path>, flags: u32) -> io::Result<()> {
    let from_w = path_wide(from);
    let to_w = to.map(path_wide);
    // SAFETY: NUL-terminated paths; a null target is only used with
    // MOVEFILE_DELAY_UNTIL_REBOOT (delete at reboot).
    let ok = unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ref().map_or(null(), |w| w.as_ptr()),
            flags,
        )
    };
    if ok == 0 {
        // SAFETY: trivially safe.
        Err(io::Error::from_raw_os_error(
            unsafe { GetLastError() } as i32
        ))
    } else {
        Ok(())
    }
}

/// Write the whole `source` into the new file `temp`.
fn copy_open_file(source: &mut (impl Read + Seek), temp: &Path) -> io::Result<()> {
    source.rewind()?;
    let mut out = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)?;
    io::copy(source, &mut out)?;
    out.sync_all()
}

fn is_in_use_error(e: &io::Error) -> bool {
    matches!(
        e.raw_os_error().map(|c| c as u32),
        Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION | ERROR_USER_MAPPED_FILE)
    )
}

/// Open a file to install from. Other openers may only read it while it is
/// open: it cannot be written, renamed or deleted until the copy is done. A
/// link is opened as itself and refused instead of followed.
fn open_source(path: &Path) -> Result<fs::File, String> {
    let file = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if is_reparse_point(&meta) {
        return Err(format!("{} is a link or junction", path.display()));
    }
    if !meta.is_file() {
        return Err(format!("{} is not a file", path.display()));
    }
    Ok(file)
}

/// Open the folder of a payload file. Files inside may still change (the
/// DACL check decides who can do that), but the folder itself cannot be
/// renamed, deleted or replaced while it is open. Windows enforces that only
/// for a handle with data access, so list access is requested too.
fn open_source_dir(path: &Path) -> Result<fs::File, String> {
    open_folder(path, FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES)
}

/// Open a folder with `access`. A junction is opened as itself and refused.
fn open_folder(path: &Path, access: u32) -> Result<fs::File, String> {
    let dir = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("cannot open the folder {}: {e}", path.display()))?;
    let meta = dir
        .metadata()
        .map_err(|e| format!("cannot read the folder {}: {e}", path.display()))?;
    if is_reparse_point(&meta) {
        return Err(format!("{} is a link or junction", path.display()));
    }
    if !meta.is_dir() {
        return Err(format!("{} is not a folder", path.display()));
    }
    Ok(dir)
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
    let _free = LocalBox(text.cast());
    let mut len = 0usize;
    // SAFETY: NUL-terminated string from ConvertSidToStringSidW.
    unsafe {
        while *text.add(len) != 0 {
            len += 1;
        }
        Some(String::from_utf16_lossy(std::slice::from_raw_parts(text, len)))
    }
}

/// Check the object behind an open handle: owned by SYSTEM, Administrators
/// or TrustedInstaller, and no DACL entry lets any other account write to
/// it (see [`trust::ace_grants_untrusted_write`]).
fn check_trusted(handle: &fs::File, path: &Path) -> Result<(), String> {
    check_trusted_with(handle, path, &[], UNPACK_HINT)
}

/// [`check_trusted`] that also accepts write rights of `also_allowed` (SID
/// strings) and ends its messages with `hint`.
fn check_trusted_with(
    handle: &fs::File,
    path: &Path,
    also_allowed: &[String],
    hint: &str,
) -> Result<(), String> {
    let what = path.display();
    let mut owner: PSID = null_mut();
    let mut dacl: *mut ACL = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid handle, the descriptor is freed by LocalBox and owner
    // and dacl point into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle.as_raw_handle() as HANDLE,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut dacl,
            null_mut(),
            &mut descriptor,
        )
    };
    let _free = LocalBox(descriptor);
    if rc != 0 {
        return Err(format!(
            "cannot read the security of {what}: {}",
            io::Error::from_raw_os_error(rc as i32)
        ));
    }
    // SAFETY: owner points into the descriptor.
    let owner_sid = (!owner.is_null())
        .then(|| unsafe { sid_string(owner) })
        .flatten();
    if !owner_sid.as_deref().is_some_and(trust::is_trusted_sid) {
        return Err(format!(
            "{what} is owned by {}, not by the administrators. {hint}",
            owner_sid.as_deref().map_or("an unknown account".to_string(), describe_sid)
        ));
    }
    if dacl.is_null() {
        return Err(format!("{what} has no access control list. {hint}"));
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
        return Err(format!(
            "cannot read the access control list of {what}: {}",
            last_os_error()
        ));
    }
    for index in 0..sizes.AceCount {
        let mut ace: *mut std::ffi::c_void = null_mut();
        // SAFETY: index < AceCount, ace points into the ACL.
        if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
            return Err(format!("{what}: unreadable access control entry"));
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
        if trust::ace_grants_write_outside(
            header.AceType,
            header.AceFlags,
            mask,
            sid.as_deref(),
            trust::FILE_WRITE_RIGHTS,
            also_allowed,
        ) {
            return Err(format!(
                "{what} can be modified by {}. {hint}",
                sid.as_deref().map_or("other accounts".to_string(), describe_sid)
            ));
        }
    }
    Ok(())
}

/// Whether SYSTEM or Administrators own the kernel object behind `handle`,
/// which needs `READ_CONTROL` access. False when that cannot be read.
pub(crate) fn kernel_object_owner_is_trusted(handle: HANDLE) -> bool {
    let mut owner: PSID = null_mut();
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: valid handle; the descriptor is freed by LocalBox and `owner`
    // points into it.
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut descriptor,
        )
    };
    let _free = LocalBox(descriptor);
    // SAFETY: a non-null owner is a valid SID inside the descriptor.
    rc == 0
        && !owner.is_null()
        && unsafe { sid_string(owner) }.is_some_and(|sid| trust::is_trusted_sid(&sid))
}

/// Advice appended to a spooler folder or file trust error.
const SPOOLER_HINT: &str = "Windows' printer driver folders and files must be writable only by \
SYSTEM, Administrators, TrustedInstaller and the Print Spooler service; no driver was added";

/// The SID string of account `name`, if Windows resolves it.
fn lookup_sid(name: &str) -> Option<String> {
    let account = wide(name);
    // A SID is at most 68 bytes; u32s keep it aligned.
    let mut sid = vec![0u32; 17];
    let mut sid_len = (sid.len() * 4) as u32;
    let mut domain = vec![0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut kind = 0;
    // SAFETY: NUL-terminated name; the buffers are writable for the sizes
    // given.
    let ok = unsafe {
        LookupAccountNameW(
            null(),
            account.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        )
    };
    if ok == 0 {
        return None;
    }
    // SAFETY: LookupAccountNameW wrote a valid SID into the buffer.
    unsafe { sid_string(sid.as_mut_ptr().cast()) }
}

/// The Print Spooler's service SIDs (`NT SERVICE\Spooler` and
/// `RESTRICTED SERVICES\PrintSpoolerService`), which hold write rights on
/// the spooler's driver folders.
pub(crate) fn spooler_sids() -> Vec<String> {
    with_spooler_sids(
        ["NT SERVICE\\Spooler", "RESTRICTED SERVICES\\PrintSpoolerService"]
            .iter()
            .filter_map(|name| lookup_sid(name))
            .collect(),
    )
}

/// An object in the spooler's driver folders must be owned by SYSTEM,
/// Administrators or TrustedInstaller, and only they and the spooler
/// (`spooler`, see [`spooler_sids`]) may hold write rights on it.
pub(crate) fn check_spooler_object(
    handle: &fs::File,
    path: &Path,
    spooler: &[String],
) -> Result<(), String> {
    check_trusted_with(handle, path, spooler, SPOOLER_HINT)
}

/// Open a folder to check its owner and DACL, without following a junction.
/// The handle has no data access, so it neither pins the folder nor fails
/// because the spooler has it open.
pub(crate) fn open_dir_no_follow(path: &Path) -> Result<fs::File, String> {
    open_folder(path, READ_CONTROL | FILE_READ_ATTRIBUTES)
}

/// Advice appended to a payload trust error.
const UNPACK_HINT: &str = "Unpack the release as an administrator into a folder that \
only administrators can write (see Install in README.md) and run the install from there. \
If the folder and files are owned by your own account, give them to the Administrators \
group from an elevated prompt: icacls \"<folder>\" /setowner *S-1-5-32-544 /T /C";

/// Install a payload file shipped with the release package as `dir\name`.
///
/// A payload comes from wherever the package was unpacked, so before anything
/// is copied its folder and the file must pass [`check_trusted`]. Both stay
/// open until the copy is done, and the file is checked and copied from the
/// same handle (see [`install_from`]).
pub(crate) fn install_payload(
    source: &Path,
    dir: &Path,
    name: &str,
    machine: Machine,
) -> Result<FileUpdate, String> {
    let payload = open_payload(source)?;
    install_from(payload.file, &payload.path, dir, name, machine)
}

/// A payload file that passed [`check_trusted`] together with its folder.
/// Both stay open, so the file read through `file` is the one checked.
pub(crate) struct Payload {
    pub(crate) file: fs::File,
    pub(crate) path: PathBuf,
    _folder: fs::File,
}

/// Open a payload file shipped with the release package and check it and its
/// folder. Every use of a payload, including one that only reads it, must go
/// through here.
pub(crate) fn open_payload(source: &Path) -> Result<Payload, String> {
    let source = std::path::absolute(source)
        .map_err(|e| format!("cannot resolve {}: {e}", source.display()))?;
    let folder = source
        .parent()
        .ok_or_else(|| format!("{} has no folder", source.display()))?;
    let folder_handle = open_source_dir(folder)?;
    check_trusted(&folder_handle, folder)?;
    let file = open_source(&source)?;
    check_trusted(&file, &source)?;
    Ok(Payload {
        file,
        path: source,
        _folder: folder_handle,
    })
}

/// Install the open `file` (opened by [`open_source`] from `source`) as
/// `dir\name`. Every read of the source goes through this one handle.
fn install_from(
    mut file: fs::File,
    source: &Path,
    dir: &Path,
    name: &str,
    machine: Machine,
) -> Result<FileUpdate, String> {
    file.rewind()
        .map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    check_pe_machine(&mut file, machine)
        .map_err(|e| format!("{} cannot be installed: {e}", source.display()))?;
    let target = dir.join(name);
    let exists = match refuse_reparse_point(&target) {
        Ok(meta) if meta.is_dir() => {
            return Err(format!("{} is a directory", target.display()));
        }
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("refusing to replace {}: {e}", target.display())),
    };
    if exists {
        let kept = if same_file(source, &target) {
            Some(FileUpdate::SameFile)
        } else if same_contents(&mut file, &target).unwrap_or(false) {
            Some(FileUpdate::Unchanged)
        } else {
            None
        };
        if let Some(kept) = kept {
            // An earlier install may have left the file owned by the
            // installing user; normalise it like a fresh copy.
            set_owner_administrators(&target)
                .map_err(|e| format!("cannot set the owner of {}: {e}", target.display()))?;
            return Ok(kept);
        }
    }

    // Write a fresh copy next to the target; it inherits the directory DACL.
    let temp = dir.join(format!("{name}.{}.new", unique_suffix()));
    copy_open_file(&mut file, &temp).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!(
            "cannot copy {} to {}: {e}",
            source.display(),
            temp.display()
        )
    })?;
    let cleanup = |message: String| {
        // The temporary file is ours; failing to delete it only leaves a
        // stray file in a folder that only administrators can write.
        match fs::remove_file(&temp) {
            Ok(()) => message,
            Err(e) => format!("{message} (also could not delete {}: {e})", temp.display()),
        }
    };
    if let Err(e) = set_owner_administrators(&temp) {
        return Err(cleanup(format!(
            "cannot set the owner of {}: {e}",
            temp.display()
        )));
    }

    match move_file(
        &temp,
        Some(&target),
        MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
    ) {
        Ok(()) => {
            return Ok(if exists {
                FileUpdate::Replaced
            } else {
                FileUpdate::Created
            })
        }
        Err(e) if exists && is_in_use_error(&e) => {}
        Err(e) => return Err(cleanup(format!("cannot replace {}: {e}", target.display()))),
    }

    let aside = dir.join(format!("{name}.{}.old", unique_suffix()));
    match swap_in_use(&temp, &target, &aside) {
        Ok(delete_scheduled) => Ok(FileUpdate::ReplacedInUse {
            aside,
            delete_scheduled,
        }),
        Err(message) => Err(cleanup(message)),
    }
}

/// Put `temp` in the place of `target`, which is in use (a loaded DLL or a
/// running exe). Such files can still be renamed: move it to `aside`, put the
/// new file in place and delete the old copy at the next reboot. Returns
/// whether that deletion could be scheduled. After an error `temp` still
/// exists.
fn swap_in_use(temp: &Path, target: &Path, aside: &Path) -> Result<bool, String> {
    if let Err(e) = move_file(target, Some(aside), MOVEFILE_WRITE_THROUGH) {
        return Err(format!(
            "{} is in use and cannot be moved aside: {e}",
            target.display()
        ));
    }
    if let Err(e) = move_file(temp, Some(target), MOVEFILE_WRITE_THROUGH) {
        let restore = move_file(aside, Some(target), MOVEFILE_WRITE_THROUGH);
        let mut message = format!("cannot install {}: {e}", target.display());
        if let Err(r) = restore {
            message.push_str(&format!(
                "; the previous file is now {} and could not be restored: {r}",
                aside.display()
            ));
        }
        return Err(message);
    }
    Ok(move_file(aside, None, MOVEFILE_DELAY_UNTIL_REBOOT).is_ok())
}

/// Why [`replace_with_bytes`] left the target as it was.
#[derive(Debug)]
pub(crate) enum ReplaceError {
    /// The target is in use. Try again, or with `aside`.
    InUse(io::Error),
    Failed(String),
}

/// Make `target` a file with exactly `bytes`, owned by `Administrators` and
/// with the permissions of its folder. A complete new file is renamed over the
/// old one, so an interruption or a full disk never leaves half a file. With
/// `aside`, a target in use is renamed and stays loaded until the programs that
/// use it end; it is deleted at the next reboot.
pub(crate) fn replace_with_bytes(
    target: &Path,
    bytes: &[u8],
    aside: bool,
) -> Result<(), ReplaceError> {
    let failed = |what: &str, e: io::Error| ReplaceError::Failed(format!("{what}: {e}"));
    let exists = match refuse_reparse_point(target) {
        Ok(meta) if !meta.is_file() => {
            return Err(ReplaceError::Failed("it is not a file".into()));
        }
        Ok(_) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(failed("it cannot be replaced", e)),
    };
    let sibling = |extension: &str| {
        let mut name = target.as_os_str().to_owned();
        name.push(format!(".{}.{extension}", unique_suffix()));
        PathBuf::from(name)
    };
    let temp = sibling("new");
    let write = || -> io::Result<()> {
        copy_open_file(&mut io::Cursor::new(bytes), &temp)?;
        set_owner_administrators(&temp)
    };
    let result = write()
        .map_err(|e| failed("a new copy cannot be written", e))
        .and_then(|()| {
            let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
            match move_file(&temp, Some(target), flags) {
                Ok(()) => Ok(()),
                Err(e) if exists && is_in_use_error(&e) => {
                    if !aside {
                        return Err(ReplaceError::InUse(e));
                    }
                    swap_in_use(&temp, target, &sibling("old"))
                        .map(|_| ())
                        .map_err(ReplaceError::Failed)
                }
                Err(e) => Err(failed("it cannot be replaced", e)),
            }
        });
    if result.is_err() {
        // Ours, and in a folder that only administrators can write. A failure
        // leaves a stray file that no driver uses.
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Outcome of [`remove_file`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRemoval {
    /// The file was deleted.
    Deleted,
    /// There was no file to delete.
    NotPresent,
    /// The file is in use; it will be deleted at the next reboot.
    ScheduledForReboot,
}

/// Delete `path`, or schedule its deletion at the next reboot when it is in
/// use (for example a DLL the spooler still has loaded).
pub(crate) fn remove_file(path: &Path) -> Result<FileRemoval, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            return Err(format!("{} is a directory", path.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(FileRemoval::NotPresent),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    }
    match fs::remove_file(path) {
        Ok(()) => return Ok(FileRemoval::Deleted),
        Err(e) if is_in_use_error(&e) => {}
        Err(e) => return Err(format!("cannot delete {}: {e}", path.display())),
    }
    // In use: move it out of the way so the name is free right away, then
    // delete it at reboot.
    let dir = path.parent().unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let aside = dir.join(format!("{name}.{}.old", unique_suffix()));
    let renamed = move_file(path, Some(&aside), MOVEFILE_WRITE_THROUGH).is_ok();
    let pending = if renamed { aside.as_path() } else { path };
    move_file(pending, None, MOVEFILE_DELAY_UNTIL_REBOOT)
        .map(|()| FileRemoval::ScheduledForReboot)
        .map_err(|e| {
            if renamed {
                format!(
                    "{} was in use and was renamed to {}, which cannot be scheduled for \
                     deletion: {e}. Delete that file by hand after a restart",
                    path.display(),
                    aside.display()
                )
            } else {
                format!(
                    "{} is in use and cannot be deleted or scheduled for deletion: {e}",
                    path.display()
                )
            }
        })
}

/// Set-up for the tests that need a real Windows file system. They change
/// files only below the temporary folder, but they need an elevated
/// administrator, so they run only when asked to.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// A folder that only administrators can change, deleted when dropped.
    pub(crate) struct Folder(pub(crate) PathBuf);

    impl Folder {
        pub(crate) fn file(&self, name: &str, contents: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, contents).unwrap();
            set_owner_administrators(&path).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            // A file that is still loaded stays until the next clean-up.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// True when the tests on Windows may run: `WRONGTA_INSTALLER_IT` is 1.
    pub(crate) fn enabled() -> bool {
        let enabled = std::env::var("WRONGTA_INSTALLER_IT").as_deref() == Ok("1");
        if !enabled {
            eprintln!("WRONGTA_INSTALLER_IT is not 1, nothing done (CI only)");
        }
        enabled
    }

    /// A new folder for one test. It fails, never skips, without
    /// administrator rights.
    pub(crate) fn folder() -> Option<Folder> {
        if !enabled() {
            return None;
        }
        let path = std::env::temp_dir().join(format!("wrongta-test-{}", unique_suffix()));
        create_secure_dir(&path).expect("run these tests as administrator");
        Some(Folder(path))
    }

    /// Run a Windows command that must succeed.
    pub(crate) fn run(program: &str, args: &[&str]) {
        let output = std::process::Command::new(program).args(args).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    }
}

#[cfg(test)]
mod on_windows {
    use super::testing::{folder, run};
    use super::*;
    use windows_sys::Win32::Foundation::{FreeLibrary, HMODULE};
    use windows_sys::Win32::System::LibraryLoader::{
        LoadLibraryExW, LOAD_LIBRARY_AS_IMAGE_RESOURCE,
    };

    /// Keeps a program file mapped, as the loader does for a DLL in use.
    /// Whether Windows then refuses to replace or delete the file can depend
    /// on its version, so the tests accept both answers and check the result.
    struct InUse(HMODULE);

    impl InUse {
        fn new(path: &Path) -> Self {
            let name = path_wide(path);
            // SAFETY: NUL-terminated path; the image is mapped, not run.
            let module =
                unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_AS_IMAGE_RESOURCE) };
            assert!(!module.is_null(), "{}", last_os_error());
            InUse(module)
        }
    }

    impl Drop for InUse {
        fn drop(&mut self) {
            // SAFETY: loaded above, freed once.
            unsafe { FreeLibrary(self.0) };
        }
    }

    fn text(path: &Path) -> &str {
        path.to_str().unwrap()
    }

    /// This test program: a real program file for this machine.
    fn program() -> Vec<u8> {
        fs::read(std::env::current_exe().unwrap()).unwrap()
    }

    fn machine() -> Machine {
        crate::install::check_architecture().unwrap()
    }

    #[test]
    fn a_secure_folder_is_created_and_used_again() {
        let Some(root) = folder() else { return };
        let dir = root.0.join("new");
        ensure_secure_dir(&dir).unwrap();
        ensure_secure_dir(&dir).unwrap();
        check_trusted(&open_dir_no_follow(&dir).unwrap(), &dir).unwrap();
        let file = root.file("file", b"");
        assert!(ensure_secure_dir(&file).unwrap_err().contains("not a directory"));
    }

    #[test]
    fn links_and_folders_of_users_are_refused() {
        let Some(root) = folder() else { return };
        let target = root.0.join("target");
        fs::create_dir(&target).unwrap();
        let link = root.0.join("link");
        run("cmd", &["/c", "mklink", "/J", text(&link), text(&target)]);
        assert!(ensure_secure_dir(&link).unwrap_err().contains("reparse point"));
        assert!(open_source_dir(&link).is_err());
        let users = root.0.join("users");
        fs::create_dir(&users).unwrap();
        run("icacls", &[text(&users), "/setowner", "*S-1-5-32-545"]);
        assert!(ensure_secure_dir(&users).unwrap_err().contains("not owned by"));
    }

    #[test]
    fn a_payload_that_users_can_change_is_refused() {
        let Some(root) = folder() else { return };
        let source = root.file("program.exe", &program());
        open_payload(&source).unwrap();
        let link = root.0.join("link.exe");
        std::os::windows::fs::symlink_file(&source, &link).unwrap();
        assert!(open_payload(&link).is_err());
        run("icacls", &[text(&source), "/grant", "*S-1-5-32-545:(W)"]);
        let error = open_payload(&source).err().unwrap();
        assert!(error.contains("can be modified by Users (S-1-5-32-545)"), "{error}");
        // A good file in a folder where users can add and rename files.
        let open = root.0.join("open");
        fs::create_dir(&open).unwrap();
        let source = open.join("program.exe");
        fs::write(&source, program()).unwrap();
        set_owner_administrators(&source).unwrap();
        set_owner_administrators(&open).unwrap();
        open_payload(&source).unwrap();
        run("icacls", &[text(&open), "/grant", "*S-1-5-32-545:(M)"]);
        assert!(open_payload(&source).err().unwrap().contains("can be modified by Users"));
    }

    #[test]
    fn the_open_folder_cannot_be_renamed() {
        let Some(root) = folder() else { return };
        let (dir, other) = (root.0.join("dir"), root.0.join("other"));
        fs::create_dir(&dir).unwrap();
        let handle = open_source_dir(&dir).unwrap();
        assert!(fs::rename(&dir, &other).is_err());
        drop(handle);
        fs::rename(&dir, &other).unwrap();
    }

    #[test]
    fn a_program_file_is_installed_also_over_one_in_use() {
        let Some(root) = folder() else { return };
        let source = root.file("source.exe", &program());
        let dir = root.0.join("installed");
        ensure_secure_dir(&dir).unwrap();
        let install = |name: &str| install_payload(&source, &dir, name, machine()).unwrap();
        assert_eq!(install("a.exe"), FileUpdate::Created);
        assert_eq!(install("a.exe"), FileUpdate::Unchanged);
        let target = dir.join("a.exe");
        fs::write(&target, b"old").unwrap();
        assert_eq!(install("a.exe"), FileUpdate::Replaced);
        assert_eq!(fs::read(&target).unwrap(), program());
        // Bytes after the image do not matter to the loader.
        let mut old = program();
        old.push(0);
        fs::write(&target, &old).unwrap();
        let in_use = InUse::new(&target);
        let update = install("a.exe");
        assert_eq!(fs::read(&target).unwrap(), program());
        drop(in_use);
        match update {
            FileUpdate::ReplacedInUse { aside, .. } => {
                assert_eq!(fs::read(&aside).unwrap(), old);
                fs::remove_file(&aside).unwrap();
            }
            other => assert_eq!(other, FileUpdate::Replaced),
        }
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1, "a temporary file is left");
    }

    #[test]
    fn a_shared_file_is_restored_as_a_whole() {
        let Some(root) = folder() else { return };
        let target = root.0.join("shared.dll");
        replace_with_bytes(&target, b"first", false).unwrap();
        replace_with_bytes(&target, b"second", false).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"second");
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 1, "a temporary file is left");

        fs::write(&target, program()).unwrap();
        let in_use = InUse::new(&target);
        match replace_with_bytes(&target, b"third", false) {
            Ok(()) => assert_eq!(fs::read(&target).unwrap(), b"third"),
            Err(ReplaceError::InUse(_)) => assert_eq!(fs::read(&target).unwrap(), program()),
            Err(error) => panic!("{error:?}"),
        }
        replace_with_bytes(&target, b"third", true).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"third");
        drop(in_use);

        let link = root.0.join("link.dll");
        std::os::windows::fs::symlink_file(&target, &link).unwrap();
        for refused in [&link, &root.0] {
            let error = replace_with_bytes(refused, b"fourth", true).unwrap_err();
            assert!(matches!(error, ReplaceError::Failed(_)), "{error:?}");
        }
        assert_eq!(fs::read(&target).unwrap(), b"third");
    }

    #[test]
    fn a_file_in_use_is_deleted_later() {
        let Some(root) = folder() else { return };
        let path = root.file("a.dll", &program());
        assert_eq!(remove_file(&root.0.join("none")), Ok(FileRemoval::NotPresent));
        let in_use = InUse::new(&path);
        let removal = remove_file(&path).unwrap();
        assert!(
            matches!(removal, FileRemoval::ScheduledForReboot | FileRemoval::Deleted),
            "{removal:?}"
        );
        assert!(!path.exists());
        drop(in_use);
        let path = root.file("b.dll", b"");
        assert_eq!(remove_file(&path), Ok(FileRemoval::Deleted));
    }
}
