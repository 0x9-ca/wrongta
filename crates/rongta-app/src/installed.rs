//! Validate the installed programs before launching them.

enum Program {
    Gui,
    Tool,
}

/// Accept only a plain absolute drive path from the known folder API.
/// Reject ambiguous components before appending the fixed program name.
fn location(program_files: &str, program: Program) -> Option<(String, String)> {
    let base = program_files.trim_end_matches('\\');
    let bytes = base.as_bytes();
    let drive_absolute =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !drive_absolute
        || base.len() > 200
        || base.contains(['/', '"', '<', '>', '|', '?', '*'])
        || base[2..].contains(':')
        || base.chars().any(char::is_control)
        || base[3..]
            .split('\\')
            .any(|part| part.is_empty() || part.ends_with(['.', ' ']))
    {
        return None;
    }
    let name = match program {
        Program::Gui => "wrongta-gui.exe",
        Program::Tool => "wrongta-tool.exe",
    };
    let dir = format!(r"{base}\Wrongta");
    let exe = format!(r"{dir}\{name}");
    Some((dir, exe))
}

use rongta_usb::trust::{is_trusted_sid, ACE_ACCESS_ALLOWED};

const WRITE_RIGHTS: u32 = rongta_usb::trust::FILE_WRITE_RIGHTS;

fn ace_grants_untrusted_write(ace_type: u8, ace_flags: u8, mask: u32, sid: Option<&str>) -> bool {
    rongta_usb::trust::ace_grants_untrusted_write(ace_type, ace_flags, mask, sid, WRITE_RIGHTS)
}

#[cfg(windows)]
pub(crate) use win::{checked_tool, Installed};
#[cfg(windows)]
pub use win::{launch_gui, launch_gui_for};

#[cfg(windows)]
mod win {
    use super::{
        ace_grants_untrusted_write, is_trusted_sid, location, Program, ACE_ACCESS_ALLOWED,
    };
    use std::ffi::c_void;
    use std::io;
    use std::ptr::{null, null_mut};
    use windows_sys::core::PWSTR;
    use windows_sys::Win32::Foundation::{
        CloseHandle, FreeLibrary, LocalFree, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetSecurityInfo, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        AclSizeInformation, GetAce, GetAclInformation, ACE_HEADER, ACL, ACL_SIZE_INFORMATION,
        DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_EXECUTE,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        READ_CONTROL,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::LibraryLoader::{
        FindResourceW, LoadLibraryExW, LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE,
    };
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramFiles, SHGetKnownFolderPath, KF_FLAG_DEFAULT,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(Some(0)).collect()
    }

    /// The caller must supply a null pointer or a terminated Windows string.
    unsafe fn read_string(ptr: PWSTR) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        let mut units = Vec::new();
        for index in 0..32768 {
            // SAFETY: The loop stops at the first terminator.
            let unit = unsafe { ptr.add(index).read_unaligned() };
            if unit == 0 {
                return String::from_utf16(&units).ok();
            }
            units.push(unit);
        }
        None
    }

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: This guard owns a valid handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    struct LocalMem(*mut c_void);

    impl Drop for LocalMem {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: The API allocated this memory with LocalAlloc.
                unsafe { LocalFree(self.0) };
            }
        }
    }

    /// The user can change environment variables, so use the known folder API.
    fn program_files() -> Result<String, String> {
        let mut path: PWSTR = null_mut();
        // SAFETY: The API receives a valid GUID and writes to a local pointer.
        let hr = unsafe {
            SHGetKnownFolderPath(
                &FOLDERID_ProgramFiles,
                KF_FLAG_DEFAULT as u32,
                null_mut(),
                &mut path,
            )
        };
        // SAFETY: The path is a NUL-terminated string when hr is S_OK.
        let text = (hr == 0).then(|| unsafe { read_string(path) }).flatten();
        // SAFETY: CoTaskMemFree accepts null and must be called in every case.
        unsafe { CoTaskMemFree(path as *const c_void) };
        if hr != 0 {
            return Err(format!(
                "Windows could not locate Program Files (0x{hr:08X})."
            ));
        }
        text.ok_or_else(|| "Windows returned an invalid Program Files path.".into())
    }

    /// Request data access so Windows enforces the sharing restrictions.
    /// The folder stays open without delete sharing to prevent renames.
    /// The executable allows only readers so it cannot be replaced or
    /// written while the process starts. The folder DACL controls writes
    /// to other files in the directory.
    fn open_for_check(path: &str, directory: bool) -> io::Result<Handle> {
        let name = wide(path);
        let (access, share, flags) = if directory {
            (
                FILE_LIST_DIRECTORY | READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            )
        } else {
            (
                FILE_READ_DATA | FILE_EXECUTE | READ_CONTROL | FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ,
                FILE_FLAG_OPEN_REPARSE_POINT,
            )
        };
        // SAFETY: The terminated path remains valid throughout the call.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                access,
                share,
                null(),
                OPEN_EXISTING,
                flags,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Handle(handle))
        }
    }

    /// The caller must supply a valid SID.
    unsafe fn sid_string(sid: PSID) -> Option<String> {
        let mut text: PWSTR = null_mut();
        // SAFETY: The caller supplies a valid SID and LocalMem frees the result.
        if unsafe { ConvertSidToStringSidW(sid, &mut text) } == 0 {
            return None;
        }
        let _free = LocalMem(text.cast());
        // SAFETY: ConvertSidToStringSidW returns a terminated string.
        unsafe { read_string(text) }
    }

    /// Check that a handle's object is not a reparse point, has the expected
    /// type, is owned by SYSTEM/Administrators/TrustedInstaller and that its
    /// DACL lets nobody else write to it.
    fn check_object(handle: &Handle, directory: bool) -> Result<(), String> {
        // SAFETY: This Windows structure accepts zero initialization.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: The handle is live and the output structure is writable.
        if unsafe { GetFileInformationByHandle(handle.0, &mut info) } == 0 {
            return Err(format!(
                "has unreadable attributes ({})",
                io::Error::last_os_error()
            ));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("is a reparse point, such as a symbolic link".into());
        }
        if !directory && info.nNumberOfLinks != 1 {
            let links = info.nNumberOfLinks;
            return Err(format!("has an invalid hard link count of {links}"));
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
            return Err(if directory {
                "is not a folder"
            } else {
                "is not a regular file"
            }
            .into());
        }

        let mut owner: PSID = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: The handle stays open and LocalMem keeps the descriptor alive
        // while the owner and DACL pointers are in use.
        let rc = unsafe {
            GetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        if rc != 0 {
            return Err(format!(
                "has unreadable security information (Windows error {rc})"
            ));
        }
        let _free = LocalMem(descriptor);
        if descriptor.is_null() {
            return Err("has no security descriptor".into());
        }
        // SAFETY: The owner points into the descriptor.
        let owner_sid = (!owner.is_null())
            .then(|| unsafe { sid_string(owner) })
            .flatten()
            .ok_or("has no readable owner SID")?;
        if !is_trusted_sid(&owner_sid) {
            return Err(format!("has an untrusted owner (SID {owner_sid})"));
        }
        if dacl.is_null() {
            return Err(
                "allows everyone to write because it has no discretionary access control list"
                    .into(),
            );
        }
        // SAFETY: This Windows structure accepts zero initialization.
        let mut sizes: ACL_SIZE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: The descriptor owns the ACL and the output buffer matches the requested structure.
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
                "has an unreadable access control list ({})",
                io::Error::last_os_error()
            ));
        }
        for index in 0..sizes.AceCount {
            let invalid = || format!("has an invalid access control entry at index {index}");
            let mut ace: *mut c_void = null_mut();
            // SAFETY: The index is below the entry count of the live ACL.
            if unsafe { GetAce(dacl, index, &mut ace) } == 0 || ace.is_null() {
                return Err(invalid());
            }
            let offset = (ace as usize)
                .checked_sub(dacl as usize)
                .ok_or_else(invalid)?;
            let remaining = (sizes.AclBytesInUse as usize)
                .checked_sub(offset)
                .ok_or_else(invalid)?;
            if remaining < std::mem::size_of::<ACE_HEADER>() {
                return Err(invalid());
            }
            // SAFETY: The header fits within the bytes used by the ACL.
            let header = unsafe { ace.cast::<ACE_HEADER>().read_unaligned() };
            if header.AceSize < 8 || usize::from(header.AceSize) > remaining {
                return Err(invalid());
            }
            // SAFETY: The first eight bytes contain the header and mask.
            let mask = unsafe { ace.cast::<u8>().add(4).cast::<u32>().read_unaligned() };
            let sid = if header.AceType == ACE_ACCESS_ALLOWED {
                if header.AceSize < 16 {
                    return Err(invalid());
                }
                // SAFETY: The SID starts at byte eight and its count is at byte nine.
                let count = unsafe { *ace.cast::<u8>().add(9) };
                if !rongta_usb::trust::allow_ace_sid_fits(header.AceSize, count) {
                    return Err(invalid());
                }
                // SAFETY: The complete SID fits within the validated entry.
                Some(
                    unsafe { sid_string(ace.cast::<u8>().add(8).cast()) }
                        .ok_or_else(|| format!("has an unreadable account SID in entry {index}"))?,
                )
            } else {
                None
            };
            if ace_grants_untrusted_write(header.AceType, header.AceFlags, mask, sid.as_deref()) {
                return Err(match sid {
                    Some(sid) => format!("grants write access to an untrusted account (SID {sid})"),
                    None => format!("has write permissions for an unidentified account in entry {index} (type {})", header.AceType),
                });
            }
        }
        Ok(())
    }

    /// Both handles prevent replacement until the caller has started the process.
    pub(crate) struct Installed {
        pub(crate) dir: String,
        pub(crate) exe: String,
        _folder: Handle,
        _file: Handle,
    }

    fn checked_handle(path: &str, directory: bool) -> Result<Handle, String> {
        let kind = if directory { "folder" } else { "file" };
        let handle = open_for_check(path, directory).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                format!("The {kind} \"{path}\" is missing.")
            } else {
                format!("Windows could not open the {kind} \"{path}\" ({error}).")
            }
        })?;
        check_object(&handle, directory)
            .map_err(|reason| format!("The {kind} \"{path}\" {reason}."))?;
        Ok(handle)
    }

    fn verify(program: Program) -> Result<Installed, String> {
        let base = program_files()?;
        let (dir, exe) =
            location(&base, program).ok_or("The Program Files path is unsafe or invalid.")?;
        let folder = checked_handle(&dir, true)?;
        let file = checked_handle(&exe, false)?;
        Ok(Installed {
            dir,
            exe,
            _folder: folder,
            _file: file,
        })
    }

    fn checked(program: Program) -> Result<Installed, String> {
        verify(program).map_err(|reason| format!("{reason} Install Wrongta first."))
    }

    pub(crate) fn checked_tool() -> Result<Installed, String> {
        checked(Program::Tool)
    }

    pub fn launch_gui() -> Result<(), String> {
        launch_gui_for(None)
    }

    /// Whether the program at the absolute path `exe` has version
    /// information. The programs of version 0.4.0 and earlier have none.
    fn has_version_information(exe: &str) -> bool {
        /// RT_VERSION, the resource type of version information. A program
        /// has at most one such resource, with the ID 1.
        const VERSION: *const u16 = 16 as _;
        const ID: *const u16 = 1 as _;
        let path = wide(exe);
        // SAFETY: The absolute path is terminated. As a data file, nothing of
        // the program is run.
        let module = unsafe {
            LoadLibraryExW(path.as_ptr(), null_mut(), LOAD_LIBRARY_AS_DATAFILE_EXCLUSIVE)
        };
        if module.is_null() {
            return false;
        }
        // SAFETY: The module is loaded, and both values are numbers and not
        // names. It is freed once and not used afterwards.
        unsafe {
            let found = !FindResourceW(module, ID, VERSION).is_null();
            FreeLibrary(module);
            found
        }
    }

    /// [`launch_gui`] with the printer of `port` selected (`--port`). A GUI
    /// of version 0.4.0 or earlier would exit because it does not know the
    /// option, so it is started without a selected printer.
    pub fn launch_gui_for(port: Option<&str>) -> Result<(), String> {
        let mut arguments = super::gui_arguments(port)?;
        let installed = checked(Program::Gui)?;
        if !arguments.is_empty() && !has_version_information(&installed.exe) {
            arguments.clear();
        }
        let Installed { dir, exe, .. } = &installed;
        let application = wide(exe);
        let mut command_line = wide(&format!("\"{exe}\"{arguments}"));
        let directory = wide(dir);
        // SAFETY: This Windows structure accepts zero initialization.
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        // SAFETY: This Windows structure accepts zero initialization.
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: The absolute path and directory are terminated and remain live.
        // Windows can write to the command line and process buffers.
        let ok = unsafe {
            CreateProcessW(
                application.as_ptr(),
                command_line.as_mut_ptr(),
                null(),
                null(),
                0,
                0,
                null(),
                directory.as_ptr(),
                &startup,
                &mut process,
            )
        };
        if ok == 0 {
            return Err(format!(
                "The installed GUI could not be started ({}).",
                io::Error::last_os_error()
            ));
        }
        drop(Handle(process.hThread));
        drop(Handle(process.hProcess));
        drop(installed);
        Ok(())
    }

    #[test]
    fn version_information_is_found_where_there_is_some() {
        let system = std::env::var("SystemRoot").unwrap();
        assert!(has_version_information(&format!(r"{system}\System32\kernel32.dll")));
        // Only the build scripts of the two programs add some.
        let own = std::env::current_exe().unwrap();
        assert!(!has_version_information(own.to_str().unwrap()));
        assert!(!has_version_information(r"C:\Wrongta does not exist.exe"));
    }
}

/// The arguments of `wrongta-gui` that select the printer of `port`, with a
/// leading space. Port names are quoted; one that could end the quotes is
/// refused, although no port name of this project can hold such characters.
#[cfg_attr(not(windows), allow(dead_code))]
fn gui_arguments(port: Option<&str>) -> Result<String, String> {
    let Some(port) = port else {
        return Ok(String::new());
    };
    if port.is_empty() || port.ends_with('\\') || port.contains(|c: char| c == '"' || c.is_control()) {
        return Err(format!("{port:?} is not a port name"));
    }
    Ok(format!(" --port \"{port}\""))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::trust::{
        ACE_ACCESS_ALLOWED_CALLBACK, ACE_ACCESS_ALLOWED_OBJECT, ACE_INHERIT_ONLY,
    };

    #[test]
    fn the_port_argument_cannot_leave_its_quotes() {
        assert_eq!(gui_arguments(None).unwrap(), "");
        assert_eq!(
            gui_arguments(Some("RongtaUSB PORT:ID-5&1&0")).unwrap(),
            " --port \"RongtaUSB PORT:ID-5&1&0\""
        );
        for bad in ["", "a\" --demo", "a\\", "a\nb", "a\0"] {
            assert!(gui_arguments(Some(bad)).is_err(), "{bad:?}");
        }
    }

    /// `NT SERVICE\TrustedInstaller`.
    const SID_TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    #[test]
    fn program_locations_are_absolute_and_fixed() {
        assert_eq!(
            location(r"C:\Program Files", Program::Gui),
            Some((
                r"C:\Program Files\Wrongta".to_string(),
                r"C:\Program Files\Wrongta\wrongta-gui.exe".to_string()
            ))
        );
        assert_eq!(
            location(r"D:\Programs\", Program::Gui),
            Some((
                r"D:\Programs\Wrongta".to_string(),
                r"D:\Programs\Wrongta\wrongta-gui.exe".to_string()
            ))
        );
        assert_eq!(
            location(r"D:\Programs", Program::Tool),
            Some((
                r"D:\Programs\Wrongta".into(),
                r"D:\Programs\Wrongta\wrongta-tool.exe".into()
            ))
        );
        for bad in [
            r"D:\Programs:stream",
            r"D:\Programs.",
            r"D:\Programs ",
            "",
            "Program Files",
            r"\Program Files",
            r"C:Program Files",
            r"\\server\share",
            r"\\?\C:\Program Files",
            r"C:\Program Files\..\Users\Public",
            r"C:\Program Files\.\x",
            r"C:\a\\b",
            "C:/Program Files",
            "C:\\Program\u{1}Files",
        ] {
            for program in [Program::Gui, Program::Tool] {
                assert_eq!(location(bad, program), None, "{bad:?}");
            }
        }
    }

    #[test]
    fn trusted_sids() {
        assert!(is_trusted_sid("S-1-5-18"));
        assert!(is_trusted_sid("S-1-5-32-544"));
        assert!(is_trusted_sid(SID_TRUSTED_INSTALLER));
        for untrusted in [
            "S-1-5-32-545",
            "S-1-5-11",
            "S-1-1-0",
            "S-1-3-0",
            "S-1-5-4",
            "",
        ] {
            assert!(!is_trusted_sid(untrusted), "{untrusted}");
        }
    }

    #[test]
    fn untrusted_write_grants_are_detected() {
        const READ_EXECUTE: u32 = 0x0012_00A9;
        const MODIFY: u32 = 0x0013_01BF;
        // Users may read and execute files in the default folder.
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            READ_EXECUTE,
            Some("S-1-5-32-545")
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            Some("S-1-5-32-544")
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            0x1F01FF,
            Some("S-1-5-18")
        ));
        // CREATOR OWNER full control only applies to children.
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            ACE_INHERIT_ONLY | 0x03,
            0x1000_0000,
            Some("S-1-3-0")
        ));
        // Reject write access for Users and Authenticated Users.
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            Some("S-1-5-32-545")
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0x10,
            0x2,
            Some("S-1-5-11")
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            0x4_0000,
            Some("S-1-1-0")
        ));
        // Reject unknown writers and callback grants.
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            None
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED_CALLBACK,
            0,
            MODIFY,
            None
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED_OBJECT,
            0,
            READ_EXECUTE,
            None
        ));
        // Deny ACEs never weaken the check.
        assert!(!ace_grants_untrusted_write(1, 0, MODIFY, Some("S-1-1-0")));
        // Reject write grants from unknown entry types.
        for unknown in [0x16u8, 0x20, 0x7F, 0xFF] {
            assert!(
                ace_grants_untrusted_write(unknown, 0, MODIFY, None),
                "type {unknown:#x}"
            );
        }
        // Reject compound write grants.
        assert!(ace_grants_untrusted_write(4, 0, MODIFY, None));
    }

    #[test]
    fn the_rule_is_the_shared_rule() {
        assert_eq!(WRITE_RIGHTS, rongta_usb::trust::FILE_WRITE_RIGHTS);
        for ace_type in 0..=u8::MAX {
            for flags in [0u8, ACE_INHERIT_ONLY, 0x03, 0x10] {
                for mask in [0u32, 0x0012_00A9, 0x0013_01BF, 0x1000_0000, 0x4_0000] {
                    for sid in [None, Some("S-1-5-18"), Some("S-1-1-0")] {
                        assert_eq!(
                            ace_grants_untrusted_write(ace_type, flags, mask, sid),
                            rongta_usb::trust::ace_grants_untrusted_write(
                                ace_type,
                                flags,
                                mask,
                                sid,
                                rongta_usb::trust::FILE_WRITE_RIGHTS
                            )
                        );
                    }
                }
            }
        }
    }
}
