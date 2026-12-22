//! Profile directories can be redirected by any program running as the user.

use std::fs;
use std::io;
use std::path::Path;

#[derive(Clone, Copy)]
pub enum WriteMode<'a> {
    Direct,
    Replace {
        temporary: &'a Path,
        remove_on_failure: bool,
    },
}

// The GUI reports the underlying I/O error and the app includes the operation and path.
#[derive(Debug)]
pub struct WriteError {
    pub source: io::Error,
    message: String,
}

impl From<WriteError> for String {
    fn from(error: WriteError) -> Self {
        error.message
    }
}

pub fn write(dir: &Path, path: &Path, text: &str, mode: WriteMode<'_>) -> Result<(), WriteError> {
    with_user_rights(|rights| rights.write(dir, path, text, mode)).map_err(|message| {
        WriteError {
            source: io::Error::other(message.clone()),
            message,
        }
    })?
}

enum Rights {
    Ordinary,
    #[cfg(windows)]
    Reduced,
}

impl Rights {
    fn write(
        &self,
        dir: &Path,
        path: &Path,
        text: &str,
        mode: WriteMode<'_>,
    ) -> Result<(), WriteError> {
        let create_error = |source| WriteError {
            message: format!("cannot create {}: {source}", dir.display()),
            source,
        };
        let write_error = |target: &Path, source| WriteError {
            message: format!("cannot write {}: {source}", target.display()),
            source,
        };
        #[cfg(windows)]
        if matches!(self, Self::Reduced) {
            let folder = win::Local::create(dir).map_err(create_error)?;
            return folder
                .write(path, text.as_bytes())
                .map_err(|e| write_error(path, e));
        }

        fs::create_dir_all(dir).map_err(create_error)?;
        match mode {
            WriteMode::Direct => fs::write(path, text).map_err(|e| write_error(path, e)),
            WriteMode::Replace {
                temporary,
                remove_on_failure,
            } => {
                fs::write(temporary, text).map_err(|e| write_error(temporary, e))?;
                fs::rename(temporary, path).map_err(|e| {
                    if remove_on_failure {
                        let _ = fs::remove_file(temporary);
                    }
                    write_error(path, e)
                })
            }
        }
    }
}

/// Runs profile writes with ordinary user rights when elevation shares the user's profile.
/// An existing thread token remains in effect throughout the call.
fn with_user_rights<T>(work: impl FnOnce(&Rights) -> T) -> Result<T, String> {
    #[cfg(windows)]
    {
        win::run(work).map_err(|e| format!("cannot use ordinary user rights: {e}"))
    }

    #[cfg(not(windows))]
    Ok(work(&Rights::Ordinary))
}

#[cfg(windows)]
mod win {
    use super::Rights;
    use std::ffi::OsString;
    use std::fs::{self, File};
    use std::io::{Error, ErrorKind, Result, Write};
    use std::mem::MaybeUninit;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BAD_LENGTH, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_TOKEN, GENERIC_WRITE,
        HANDLE,
    };
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        VOLUME_NAME_GUID,
    };
    use windows_sys::Win32::System::SystemServices::SE_GROUP_INTEGRITY;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
    };

    fn check(ok: i32) -> Result<()> {
        if ok == 0 {
            Err(Error::last_os_error())
        } else {
            Ok(())
        }
    }

    const LOCAL_ONLY: &str = "This program is running as administrator and saves settings only to a local disk in that case. Start it normally to save them.";

    fn local_path(file: &File) -> Result<PathBuf> {
        let mut buffer = vec![0u16; 32768];
        // SAFETY: The handle is live and the buffer length counts writable UTF-16 units.
        let len = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                VOLUME_NAME_GUID,
            )
        } as usize;
        if len == 0 || len >= buffer.len() {
            return Err(Error::other(LOCAL_ONLY));
        }
        let name = OsString::from_wide(&buffer[..len]);
        if !name.as_encoded_bytes().starts_with(br"\\?\Volume{") {
            return Err(Error::other(LOCAL_ONLY));
        }
        Ok(name.into())
    }

    pub(super) struct Local {
        directories: Vec<File>,
        path: PathBuf,
    }

    impl Local {
        fn open(path: &Path) -> Result<(File, PathBuf)> {
            let directory = File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)?;
            let path = local_path(&directory)?;
            if !directory.metadata()?.is_dir() {
                return Err(ErrorKind::NotADirectory.into());
            }
            Ok((directory, path))
        }

        pub(super) fn create(dir: &Path) -> Result<Self> {
            let absolute = std::path::absolute(dir)?;
            let mut ancestor = absolute.as_path();
            let mut missing = Vec::new();
            let (directory, path) = loop {
                match Self::open(ancestor) {
                    Ok(folder) => break folder,
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        let Some(name) = ancestor.file_name() else {
                            return Err(e);
                        };
                        missing.push(name);
                        ancestor = ancestor.parent().ok_or(e)?;
                    }
                    Err(e) => return Err(e),
                }
            };
            let mut folder = Self {
                directories: vec![directory],
                path,
            };
            // Keep every checked directory open so its name stays fixed during the write.
            for name in missing.into_iter().rev() {
                let next = folder.child(Path::new(name))?;
                match fs::create_dir(&next) {
                    Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e),
                    _ => {}
                }
                let (directory, path) = Self::open(&next)?;
                folder.directories.push(directory);
                folder.path = path;
            }
            Ok(folder)
        }

        fn child(&self, path: &Path) -> Result<PathBuf> {
            let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
            if name
                .as_encoded_bytes()
                .iter()
                .any(|c| matches!(c, 0 | b':' | b'/' | b'\\'))
            {
                return Err(ErrorKind::InvalidInput.into());
            }
            Ok(self.path.join(name))
        }

        pub(super) fn write(&self, path: &Path, contents: &[u8]) -> Result<()> {
            let mut file = File::options()
                .write(true)
                .access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES)
                .create(true)
                .truncate(false)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .open(self.child(path)?)?;
            let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
            // SAFETY: The output type and size match FileAttributeTagInfo.
            check(unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle(),
                    FileAttributeTagInfo,
                    (&raw mut info).cast(),
                    size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
                )
            })?;
            if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(Error::other("the file is a link"));
            }
            local_path(&file)?;
            file.set_len(0)?;
            file.write_all(contents)
        }
    }

    struct Token(HANDLE);

    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: Each successful token call transfers one handle to this owner.
            unsafe { CloseHandle(self.0) };
        }
    }

    fn thread_token() -> Result<Option<Token>> {
        let mut handle = null_mut();
        // The reduced identity may lack access to its own token object.
        // SAFETY: The output is writable and OpenAsSelf selects the process identity.
        if unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) } != 0 {
            return Ok(Some(Token(handle)));
        }
        let error = Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_NO_TOKEN as i32) {
            Ok(None)
        } else {
            Err(error)
        }
    }

    // The allocation keeps any trailing SID alive and aligns the header for T.
    struct Info<T>(Vec<MaybeUninit<T>>);

    impl<T> Info<T> {
        /// The caller must match T to the header returned for this information class.
        unsafe fn query(token: &Token, class: TOKEN_INFORMATION_CLASS) -> Result<Self> {
            let mut bytes = 0;
            // SAFETY: A null buffer with zero capacity requests the required size.
            let ok = unsafe { GetTokenInformation(token.0, class, null_mut(), 0, &mut bytes) };
            if ok == 0 {
                let error = Error::last_os_error();
                let code = error.raw_os_error();
                if bytes == 0
                    || (code != Some(ERROR_INSUFFICIENT_BUFFER as i32)
                        && code != Some(ERROR_BAD_LENGTH as i32))
                {
                    return Err(error);
                }
            }
            if (bytes as usize) < size_of::<T>() {
                return Err(Error::other(
                    "Windows returned an incomplete token information size.",
                ));
            }
            let count = (bytes as usize).div_ceil(size_of::<T>());
            let mut data = Vec::<MaybeUninit<T>>::with_capacity(count);
            data.resize_with(count, MaybeUninit::uninit);
            // SAFETY: The allocation covers the requested bytes including any trailing data.
            check(unsafe {
                GetTokenInformation(token.0, class, data.as_mut_ptr().cast(), bytes, &mut bytes)
            })?;
            Ok(Self(data))
        }

        fn header(&self) -> &T {
            // SAFETY: A successful query initialized the matching header.
            unsafe { self.0[0].assume_init_ref() }
        }
    }

    #[repr(transparent)]
    struct Sid([u32; SECURITY_MAX_SID_SIZE as usize / 4]);

    impl Sid {
        fn new(kind: WELL_KNOWN_SID_TYPE) -> Result<Self> {
            let mut sid = Self([0; SECURITY_MAX_SID_SIZE as usize / 4]);
            let mut bytes = SECURITY_MAX_SID_SIZE;
            // SAFETY: These well-known SIDs require no domain and fit in the aligned buffer.
            check(unsafe { CreateWellKnownSid(kind, null_mut(), sid.ptr(), &mut bytes) })?;
            Ok(sid)
        }

        fn ptr(&mut self) -> PSID {
            self.0.as_mut_ptr().cast()
        }
    }

    // The length passed to SetTokenInformation includes the SID following the label.
    #[repr(C)]
    struct Integrity {
        label: TOKEN_MANDATORY_LABEL,
        sid: Sid,
    }

    fn restricted(admins: &mut Sid, medium: &Sid) -> Result<Token> {
        let mut handle = null_mut();
        // CreateRestrictedToken gives its result the same access rights as the source handle.
        // SAFETY: The process pseudo-handle is valid and each output is owned on success.
        unsafe {
            check(OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
                &mut handle,
            ))?;
            let process = Token(handle);
            let disabled = SID_AND_ATTRIBUTES {
                Sid: admins.ptr(),
                Attributes: 0,
            };
            check(CreateRestrictedToken(
                process.0,
                DISABLE_MAX_PRIVILEGE | LUA_TOKEN,
                1,
                &disabled,
                0,
                null(),
                0,
                null(),
                &mut handle,
            ))?;
            let token = Token(handle);
            let mut integrity = Integrity {
                label: TOKEN_MANDATORY_LABEL::default(),
                sid: Sid(medium.0),
            };
            integrity.label.Label = SID_AND_ATTRIBUTES {
                Sid: integrity.sid.ptr(),
                Attributes: SE_GROUP_INTEGRITY as u32,
            };
            check(SetTokenInformation(
                token.0,
                TokenIntegrityLevel,
                (&raw const integrity).cast(),
                size_of::<TOKEN_MANDATORY_LABEL>() as u32 + GetLengthSid(integrity.label.Label.Sid),
            ))?;

            // A disabled Administrators group cannot own new files. Profile files inherit
            // their access rules from the directory, so the default DACL needs no change.
            let user = Info::<TOKEN_USER>::query(&token, TokenUser)?;
            let owner = TOKEN_OWNER {
                Owner: user.header().User.Sid,
            };
            check(SetTokenInformation(
                token.0,
                TokenOwner,
                (&raw const owner).cast(),
                size_of::<TOKEN_OWNER>() as u32,
            ))?;
            Ok(token)
        }
    }

    struct Revert;

    impl Drop for Revert {
        fn drop(&mut self) {
            // SAFETY: The guard stays on the thread that started impersonation.
            if unsafe { RevertToSelf() } == 0 {
                // Abort because the thread cannot safely continue with an unknown identity.
                std::process::abort();
            }
        }
    }

    pub(super) fn run<T>(work: impl FnOnce(&Rights) -> T) -> Result<T> {
        // A property page host may deny access to its process token.
        if thread_token()?.is_some()
            || !crate::elevate::shares_profile_with_unelevated().map_err(Error::other)?
        {
            return Ok(work(&Rights::Ordinary));
        }
        reduced(work)
    }

    fn reduced<T>(work: impl FnOnce(&Rights) -> T) -> Result<T> {
        let mut admins = Sid::new(WinBuiltinAdministratorsSid)?;
        let mut medium = Sid::new(WinMediumLabelSid)?;
        let token = restricted(&mut admins, &medium)?;
        // SAFETY: The restricted primary token remains open throughout impersonation.
        check(unsafe { ImpersonateLoggedOnUser(token.0) })?;
        let _revert = Revert;

        // Windows can silently lower the impersonation level to identification.
        let active = thread_token()?.ok_or_else(|| Error::other("The thread has no token."))?;
        // SAFETY: Each header matches its class and all SID buffers outlive the checks.
        unsafe {
            let stats = Info::<TOKEN_STATISTICS>::query(&active, TokenStatistics)?;
            let label = Info::<TOKEN_MANDATORY_LABEL>::query(&active, TokenIntegrityLevel)?;
            if stats.header().TokenType != TokenImpersonation
                || stats.header().ImpersonationLevel != SecurityImpersonation
            {
                return Err(Error::other(
                    "Windows did not grant the requested impersonation level.",
                ));
            }
            if EqualSid(label.header().Label.Sid, medium.ptr()) == 0 {
                return Err(Error::other("The thread token lacks medium integrity."));
            }
            let mut member = 0;
            check(CheckTokenMembership(active.0, admins.ptr(), &mut member))?;
            if member != 0 {
                return Err(Error::other("The Administrators group remains enabled."));
            }
        }
        Ok(work(&Rights::Reduced))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::user_files::{with_user_rights, WriteMode};
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::fs::{symlink_dir, symlink_file};
        use std::process::Command;
        use windows_sys::Win32::Foundation::{LocalFree, ERROR_ACCESS_DENIED};
        use windows_sys::Win32::Security::Authorization::{
            ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        };

        struct Directory(PathBuf);

        impl Directory {
            fn create(parent: PathBuf) -> Self {
                let path = parent.join(format!("wrongta-rights-{}", std::process::id()));
                fs::create_dir(&path).unwrap();
                Self(path)
            }
        }

        impl Drop for Directory {
            fn drop(&mut self) {
                // Remove the junction before cleaning up its containing directory.
                let _ = fs::remove_dir(self.0.join("junction"));
                if let Err(e) = fs::remove_dir_all(&self.0) {
                    eprintln!("Could not remove the test directory: {e}");
                }
            }
        }

        fn token_id() -> (u32, i32) {
            let token = thread_token().unwrap().unwrap();
            // SAFETY: TokenStatistics returns a TOKEN_STATISTICS header.
            let stats =
                unsafe { Info::<TOKEN_STATISTICS>::query(&token, TokenStatistics) }.unwrap();
            let id = stats.header().TokenId;
            (id.LowPart, id.HighPart)
        }

        fn assert_reduced_privileges() {
            let token = thread_token().unwrap().unwrap();
            let mut bytes = 0;
            // SAFETY: A null buffer with zero capacity requests the required size.
            unsafe { GetTokenInformation(token.0, TokenPrivileges, null_mut(), 0, &mut bytes) };
            let offset = std::mem::offset_of!(TOKEN_PRIVILEGES, Privileges);
            assert!(bytes as usize >= offset);
            let slots = (bytes as usize).div_ceil(size_of::<TOKEN_PRIVILEGES>());
            let mut buffer = vec![TOKEN_PRIVILEGES::default(); slots];
            let mut written = 0;
            // SAFETY: The aligned allocation covers all requested bytes.
            check(unsafe {
                GetTokenInformation(
                    token.0,
                    TokenPrivileges,
                    buffer.as_mut_ptr().cast(),
                    bytes,
                    &mut written,
                )
            })
            .unwrap();
            assert!(written <= bytes && written as usize >= offset);
            let count = buffer[0].PrivilegeCount as usize;
            println!("The reduced token's privilege count is {count}.");
            assert!(count <= (written as usize - offset) / size_of::<LUID_AND_ATTRIBUTES>());
            // SAFETY: The field offset aligns the entries within the live allocation.
            // The bounds above cover every entry Windows initialized. Deriving the
            // pointer from the vector preserves access beyond the first array element.
            let privileges = unsafe {
                std::slice::from_raw_parts(
                    buffer
                        .as_ptr()
                        .byte_add(offset)
                        .cast::<LUID_AND_ATTRIBUTES>(),
                    count,
                )
            };
            let enabled = privileges
                .iter()
                .filter(|entry| entry.Attributes & SE_PRIVILEGE_ENABLED != 0)
                .count();
            assert!(enabled <= 1);
        }

        fn file_owner(file: &fs::File) -> Sid {
            let mut owner = null_mut();
            let mut descriptor = null_mut();
            // SAFETY: The descriptor owns the owner SID until LocalFree releases it.
            unsafe {
                let error = GetSecurityInfo(
                    file.as_raw_handle(),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut descriptor,
                );
                assert_eq!(error, 0);
                let mut sid = Sid([0; SECURITY_MAX_SID_SIZE as usize / 4]);
                let copied = check(CopySid(SECURITY_MAX_SID_SIZE, sid.ptr(), owner));
                LocalFree(descriptor);
                copied.unwrap();
                sid
            }
        }

        fn assert_user_owner(path: &Path) {
            let file = fs::File::open(path).unwrap();
            let token = thread_token().unwrap().unwrap();
            // SAFETY: The TokenUser buffer keeps the user SID alive during the comparison.
            unsafe {
                let user = Info::<TOKEN_USER>::query(&token, TokenUser).unwrap();
                assert_ne!(EqualSid(file_owner(&file).ptr(), user.header().User.Sid), 0);
            }
        }

        fn directory_owner(path: &Path) -> Sid {
            let directory = fs::File::options()
                .read(true)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap();
            file_owner(&directory)
        }

        fn protect_directory(path: &Path) {
            let mut owner = directory_owner(path);
            let mut text = null_mut();
            // SAFETY: Windows returns a terminated SID string that remains valid until LocalFree.
            let initial = unsafe {
                check(ConvertSidToStringSidA(owner.ptr(), &mut text)).unwrap();
                let sid = std::ffi::CStr::from_ptr(text.cast()).to_owned();
                LocalFree(text.cast());
                sid
            };
            println!(
                "Windows created the protected folder with owner {}.",
                initial.to_str().unwrap()
            );

            // Administrators own the folder. Files and folders inherit full control for SYSTEM
            // and Administrators and read and execute access for Users.
            let security =
                windows_sys::core::w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FRFX;;;BU)");
            let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
            let mut descriptor = null_mut();
            // SAFETY: Both strings are terminated and the descriptor stays valid through the call.
            unsafe {
                check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    security,
                    SDDL_REVISION_1,
                    &mut descriptor,
                    null_mut(),
                ))
                .unwrap();
                let result = check(SetFileSecurityW(
                    path.as_ptr(),
                    OWNER_SECURITY_INFORMATION
                        | DACL_SECURITY_INFORMATION
                        | PROTECTED_DACL_SECURITY_INFORMATION,
                    descriptor,
                ));
                LocalFree(descriptor);
                result.unwrap();
            }
        }

        fn assert_admin_owner(path: &Path) {
            let mut owner = directory_owner(path);
            let mut admins = Sid::new(WinBuiltinAdministratorsSid).unwrap();
            // SAFETY: Both local buffers keep their SIDs alive during the comparison.
            assert!(
                unsafe { EqualSid(owner.ptr(), admins.ptr()) != 0 },
                r"The denial checks require BUILTIN\Administrators to own the protected folder."
            );
        }

        fn assert_denied(path: &Path) {
            let error = fs::write(path, b"changed").unwrap_err();
            assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        }

        fn contents(dir: &Path) -> std::collections::BTreeMap<OsString, Vec<u8>> {
            fs::read_dir(dir)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), fs::read(entry.path()).unwrap())
                })
                .collect()
        }

        #[test]
        fn elevated_file_operations() {
            if std::env::var("WRONGTA_USER_RIGHTS_IT").as_deref() != Ok("1") {
                return;
            }
            assert!(crate::elevate::is_elevated().unwrap());
            assert!(thread_token().unwrap().is_none());
            let protected = Directory::create(std::env::var_os("ProgramFiles").unwrap().into());
            protect_directory(&protected.0);
            assert_admin_owner(&protected.0);
            let temp = Directory::create(std::env::temp_dir());
            let overwrite = temp.0.join("overwrite");
            let replace = temp.0.join("replace");
            fs::write(&overwrite, b"original").unwrap();
            fs::write(&replace, b"original").unwrap();
            let existing = protected.0.join("existing");
            let new = protected.0.join("new");
            fs::write(&existing, b"original").unwrap();
            let relative = protected.0.strip_prefix(r"C:\").unwrap();
            let share = Path::new(r"\\localhost\C$").join(relative);
            let loopback = Path::new(r"\\127.0.0.1\C$").join(relative);
            let junction = temp.0.join("junction");
            assert!(Command::new("cmd")
                .args(["/d", "/c", "mklink", "/J"])
                .arg(&junction)
                .arg(&protected.0)
                .status()
                .unwrap()
                .success());

            let local_link = temp.0.join("local-link");
            let share_link = temp.0.join("share-link");
            let folder_link = temp.0.join("folder-link");
            symlink_file(&existing, &local_link).unwrap();
            symlink_file(share.join("existing"), &share_link).unwrap();
            symlink_dir(&share, &folder_link).unwrap();

            reduced(|rights| {
                assert_reduced_privileges();
                assert_denied(&new);
                assert_denied(&existing);
                assert_denied(&junction.join("redirected"));
                match fs::write(share.join("redirected"), b"changed") {
                    Ok(()) => println!("loopback share write: WRITTEN"),
                    Err(e) => match e.raw_os_error() {
                        Some(code) => println!("loopback share write: refused (error {code})"),
                        None => println!("loopback share write: refused ({e})"),
                    },
                }

                let original = contents(&protected.0);
                let tmp = temp.0.join("unused.tmp");
                let replace_mode = WriteMode::Replace {
                    temporary: &tmp,
                    remove_on_failure: true,
                };
                for link in [&local_link, &share_link] {
                    let error = rights
                        .write(&temp.0, link, "changed", replace_mode)
                        .unwrap_err();
                    assert_eq!(error.source.to_string(), "the file is a link");
                    assert!(link.is_symlink());
                    assert_eq!(contents(&protected.0), original);
                }
                for dir in [
                    &share,
                    &loopback,
                    &share.join(r"missing\deeper"),
                    &folder_link,
                ] {
                    let error = rights
                        .write(dir, &dir.join("new"), "changed", WriteMode::Direct)
                        .unwrap_err();
                    assert_eq!(error.source.to_string(), LOCAL_ONLY);
                    assert_eq!(contents(&protected.0), original);
                }
                assert!(folder_link.is_symlink());

                let subfolder = temp.0.join("subfolder").join("deeper");
                for (name, existing, mode) in [
                    ("direct", &overwrite, WriteMode::Direct),
                    ("replace", &replace, replace_mode),
                ] {
                    let path = subfolder.join(name);
                    rights.write(&subfolder, &path, "new", mode).unwrap();
                    assert_eq!(fs::read(&path).unwrap(), b"new");
                    assert_user_owner(&path);
                    rights.write(&temp.0, existing, "new", mode).unwrap();
                    assert_eq!(fs::read(existing).unwrap(), b"new");
                    assert!(!tmp.exists());
                }

                fs::write(&tmp, b"untouched").unwrap();
                rights
                    .write(&temp.0, &replace, "updated", replace_mode)
                    .unwrap();
                assert_eq!(fs::read(&tmp).unwrap(), b"untouched");
                assert_eq!(fs::read(&replace).unwrap(), b"updated");
                fs::rename(subfolder.join("replace"), &replace).unwrap();
                assert_eq!(fs::read(&replace).unwrap(), b"new");

                let parent = temp.0.join("parent");
                fs::create_dir(&parent).unwrap();
                let child = parent.join("settings");
                for expected_handles in [2, 1] {
                    let held = Local::create(&child).unwrap();
                    assert_eq!(held.directories.len(), expected_handles);
                    std::thread::scope(|scope| {
                        scope.spawn(|| {
                            assert!(thread_token().unwrap().is_none());
                            for dir in [&child, &parent] {
                                fs::rename(dir, dir.with_file_name("moved")).unwrap_err();
                            }
                            drop(held);
                            for dir in [&child, &parent] {
                                let moved = dir.with_file_name("moved");
                                fs::rename(dir, &moved).unwrap();
                                fs::rename(&moved, dir).unwrap();
                            }
                        });
                    });
                }

                let source = temp.0.join("source");
                let target = temp.0.join("target");
                rights
                    .write(&temp.0, &source, "new", WriteMode::Direct)
                    .unwrap();
                assert_user_owner(&source);
                fs::write(&target, b"old").unwrap();
                fs::rename(&source, &target).unwrap();
                assert_eq!(fs::read(&target).unwrap(), b"new");
                fs::remove_file(&target).unwrap();
                assert!(!target.exists());

                let before = token_id();
                assert_eq!(
                    with_user_rights(|inner| {
                        assert!(matches!(inner, Rights::Ordinary));
                        token_id()
                    })
                    .unwrap(),
                    before
                );
                assert_eq!(token_id(), before);
            })
            .unwrap();
            assert!(thread_token().unwrap().is_none());
            assert_eq!(fs::read(&existing).unwrap(), b"original");
            fs::write(&new, b"restored").unwrap();

            let panic = std::panic::catch_unwind(|| {
                reduced(|_| {
                    assert_denied(&existing);
                    panic!("The test triggered a panic during impersonation.");
                })
                .unwrap();
            })
            .unwrap_err();
            assert_eq!(
                panic.downcast_ref::<&str>().copied(),
                Some("The test triggered a panic during impersonation.")
            );
            assert!(thread_token().unwrap().is_none());
            fs::write(existing, b"restored").unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{fs, with_user_rights, Rights, WriteMode};
    use std::path::PathBuf;

    struct Directory(PathBuf);

    impl Drop for Directory {
        fn drop(&mut self) {
            let result = fs::remove_dir_all(&self.0);
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }

    #[test]
    fn ordinary_file_operations() {
        let root = PathBuf::from(format!("wrongta-files-{}", std::process::id()));
        for root in [std::env::temp_dir().join(&root), root] {
            fs::create_dir(&root).unwrap();
            let root = Directory(root);
            let dir = root.0.join("settings");
            let temporary = dir.join("source");
            let target = dir.join("target");
            let replace = |remove_on_failure| WriteMode::Replace {
                temporary: &temporary,
                remove_on_failure,
            };
            for mode in [WriteMode::Direct, replace(true), replace(false)] {
                for text in ["original", "new"] {
                    Rights::Ordinary.write(&dir, &target, text, mode).unwrap();
                    assert_eq!(fs::read(&target).unwrap(), text.as_bytes());
                    assert!(!temporary.exists());
                }
                fs::remove_file(&target).unwrap();
            }

            fs::create_dir(&target).unwrap();
            for remove in [true, false] {
                let error = Rights::Ordinary
                    .write(&dir, &target, "new", replace(remove))
                    .unwrap_err();
                assert_eq!(
                    error.message,
                    format!("cannot write {}: {}", target.display(), error.source)
                );
                assert_eq!(temporary.exists(), !remove);
            }
            assert_eq!(fs::read(&temporary).unwrap(), b"new");
            fs::remove_file(&temporary).unwrap();
        }
    }

    #[test]
    fn returns_work_value() {
        assert_eq!(with_user_rights(|_| 42), Ok(42));
    }

    #[test]
    fn preserves_work_error() {
        assert_eq!(with_user_rights(|_| Err::<(), _>(17)), Ok(Err(17)));
    }
}
