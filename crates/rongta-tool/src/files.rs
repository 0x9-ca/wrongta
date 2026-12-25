//! Files that a command reads and writes where the user wants them.

use std::fs::{self, File, Metadata};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use rongta_app::user_files::{new_file, Readers};
use rongta_image::files::Text;

use crate::error::{Failure, Outcome};
use crate::output::{self, note, warning};

/// `file` may be `-` for stdout, but not when that holds a JSON document.
pub(crate) fn check(file: &str) -> Outcome {
    if file == "-" && output::json() {
        return Err(Failure::usage(
            "--json cannot be used with the file `-`: both write to stdout. Nothing was done",
        ));
    }
    Ok(())
}

/// [`check`] for data that is not text. Bytes on a terminal are of no use, and
/// Windows refuses to show them.
pub(crate) fn check_binary(file: &str) -> Outcome {
    if file == "-" && !output::json() && io::stdout().is_terminal() {
        return Err(Failure::usage(
            "the file `-` is stdout, and the data cannot be shown on a terminal. Give a file \
             name, or pass the output on with `|` or `>`. Nothing was done",
        ));
    }
    check(file)
}

/// Write `data` to `file`, or to stdout for `-`.
pub(crate) fn write(file: &str, data: impl AsRef<[u8]>) -> Outcome {
    write_to(file, data.as_ref(), false)
}

/// [`write`] for data that may hold a password. If `secret`, only the user
/// may read the file on Unix. On Windows the folder decides that for a new
/// file, and a file that exists keeps its access list.
pub(crate) fn write_to(file: &str, data: &[u8], secret: bool) -> Outcome {
    if file == "-" {
        output::raw(data);
        return Ok(());
    }
    replace_with(Path::new(file), data, secret)?;
    note!("wrote {file}");
    Ok(())
}

/// Write a file in one step: until the new data is complete the old file
/// stays, and a program that reads the file never sees a part of it. A file
/// that exists keeps its access rights, and a read-only one is refused.
///
/// On Windows a file with an access list of its own is written in place. A
/// new file would have the list of the folder, and others could read what
/// the user had protected.
pub(crate) fn replace(path: &Path, data: impl AsRef<[u8]>) -> Outcome {
    replace_with(path, data.as_ref(), false)
}

fn replace_with(path: &Path, data: &[u8], secret: bool) -> Outcome {
    // A link stays, and the file it leads to is replaced.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let by_new_file = |old: Option<&Metadata>| {
        let mut name = target.clone().into_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        replace_through(&PathBuf::from(name), &target, old, data, secret)
    };
    let written = match fs::metadata(&target) {
        // The rename would replace it all the same.
        Ok(old) if old.is_file() && old.permissions().readonly() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the file is read-only",
        )),
        #[cfg(windows)]
        Ok(old) if old.is_file() && has_own_access_list(&target) => fs::write(&target, data),
        Ok(old) if old.is_file() => by_new_file(Some(&old)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => by_new_file(None),
        // A device such as /dev/null, or NUL, about which Windows gives only
        // an error. For a folder this gives the error.
        _ => fs::write(&target, data),
    };
    written.map_err(|e| format!("cannot write {}: {e}", path.display()).into())
}

/// Write `data` to the new file `temporary` and rename it over `target`. `old`
/// is what is known about the file that `target` is now.
fn replace_through(
    temporary: &Path,
    target: &Path,
    old: Option<&Metadata>,
    data: &[u8],
    secret: bool,
) -> io::Result<()> {
    // For the user only until it has the rights of the old file. A file that
    // somebody else put there is neither followed nor removed.
    let readers = Readers::with_secret(secret || old.is_some());
    let mut file = new_file(readers).open(temporary)?;
    let written = (|| {
        #[cfg(unix)]
        if let Some(old) = old.filter(|_| !secret) {
            use std::os::unix::fs::PermissionsExt;
            let mode = old.permissions().mode() & 0o777;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        file.write_all(data)?;
        file.sync_all()
    })();
    drop(file);
    let replaced = written.and_then(|()| fs::rename(temporary, target));
    if replaced.is_err() {
        let _ = fs::remove_file(temporary);
    }
    replaced
}

/// Whether the access list of the file `path` has more than what the folder
/// gives to every file in it. Also true when Windows does not say.
#[cfg(windows)]
fn has_own_access_list(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{LocalFree, ERROR_SUCCESS};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetAce, GetSecurityDescriptorControl, ACE_HEADER, DACL_SECURITY_INFORMATION, INHERITED_ACE,
        SE_DACL_PROTECTED,
    };

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut list = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: a terminated path and valid places for the results.
    let code = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut list,
            null_mut(),
            &mut descriptor,
        )
    };
    if code != ERROR_SUCCESS {
        return true;
    }
    let (mut control, mut revision) = (0, 0);
    // SAFETY: `descriptor` and `list`, which points into it, are valid until
    // `descriptor` is freed, once, at the end. GetAce gives a valid entry of
    // the list, and every entry starts with an ACE_HEADER.
    unsafe {
        // The folder adds nothing to a protected list.
        let protected = GetSecurityDescriptorControl(descriptor, &mut control, &mut revision) == 0
            || control & SE_DACL_PROTECTED != 0;
        // A drive without access rights, such as most USB sticks, has no list.
        let count = if list.is_null() { 0 } else { (*list).AceCount };
        let own = protected
            || (0..u32::from(count)).any(|index| {
                let mut entry = null_mut();
                GetAce(list, index, &mut entry) == 0
                    || u32::from((*entry.cast::<ACE_HEADER>()).AceFlags) & INHERITED_ACE == 0
            });
        LocalFree(descriptor);
        own
    }
}

/// Create `folder`, or use it when it is empty. Files of a set among others
/// could not be told apart, and none may be overwritten.
pub(crate) fn new_folder(folder: &str) -> Outcome<PathBuf> {
    let path = PathBuf::from(folder);
    match fs::create_dir(&path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let empty = fs::read_dir(&path).map(|mut entries| entries.next().is_none());
            if !empty.map_err(|e| format!("cannot use {folder}: {e}"))? {
                return Err(format!("{folder} is not empty. Name a new folder").into());
            }
        }
        created => created.map_err(|e| format!("cannot create {folder}: {e}"))?,
    }
    Ok(path)
}

/// Read `file`, or stdin for `-`. More than `most` bytes are an error, so that
/// a wrong file or an endless pipe cannot fill the memory.
pub(crate) fn read(file: &str, most: u64) -> Outcome<Vec<u8>> {
    let read = || -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        let input: &mut dyn Read = if file == "-" {
            &mut io::stdin().lock()
        } else {
            &mut File::open(file)?
        };
        input.take(most + 1).read_to_end(&mut data)?;
        if data.len() as u64 > most {
            let limit = most >> 20;
            return Err(io::Error::other(format!("it is larger than {limit} MiB")));
        }
        Ok(data)
    };
    read().map_err(|e| format!("cannot read {}: {e}", source_name(file)).into())
}

/// Read a text file: UTF-8, or UTF-16 with a mark in front, which Windows
/// PowerShell writes. Any other encoding would have to be guessed, and a wrong
/// guess is only noticed on paper.
pub(crate) fn read_text(file: &str, most: u64) -> Outcome<String> {
    rongta_image::files::text(&read(file, most)?)
        .and_then(Text::certain)
        .map_err(|reason| format!("cannot read {}: {reason}", source_name(file)).into())
}

/// Read a template or a file with values. Excel saves a plain CSV file with
/// the code page of the PC, so that is accepted here, as in the window.
pub(crate) fn read_receipt_text(file: &str, most: u64) -> Outcome<String> {
    let name = source_name(file);
    let text = rongta_image::files::text(&read(file, most)?)
        .map_err(|reason| format!("cannot read {name}: {reason}"))?;
    if text.guessed {
        warning!(
            "{name} is not UTF-8 text. It was read with the Windows code page of Western Europe. \
             If characters are wrong, save it as UTF-8 (in Excel: CSV UTF-8)"
        );
    }
    Ok(text.text)
}

/// `file` as the user knows it.
pub(crate) fn source_name(file: &str) -> &str {
    match file {
        "-" => "stdin",
        file => file,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_as_a_whole() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("printer.prom");
        for text in ["first\n", "second\n"] {
            replace(&file, text).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        assert!(replace(&dir, "text").is_err());
        assert!(replace(&dir.join("missing").join("file"), "text").is_err());
        // The temporary file of another program is left alone.
        let taken = dir.join("taken.tmp");
        fs::write(&taken, "other").unwrap();
        let old = fs::metadata(&file).unwrap();
        for old in [None, Some(&old)] {
            assert!(replace_through(&taken, &file, old, b"third\n", false).is_err());
        }
        assert_eq!(fs::read_to_string(&taken).unwrap(), "other");
        assert_eq!(fs::read_to_string(&file).unwrap(), "second\n");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            replace(&link, "through the link\n").unwrap();
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&file).unwrap(), "through the link\n");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_read_only_file_is_not_replaced() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-ro-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("till.txt");
        fs::write(&file, "old").unwrap();
        let writable = fs::metadata(&file).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&file, read_only).unwrap();
        for secret in [false, true] {
            let failure = replace_with(&file, b"new", secret).unwrap_err();
            assert!(failure.message.ends_with("the file is read-only"), "{failure}");
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "old");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::set_permissions(&file, writable).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_file_keeps_its_access_rights() {
        use std::os::unix::fs::PermissionsExt;
        let file = std::env::temp_dir().join(format!("wrongta-tool-mode-{}", std::process::id()));
        for (before, secret, after) in [
            (0o600, false, 0o600),
            // More than the mask of a usual process gives to a new file.
            (0o666, false, 0o666),
            (0o600, true, 0o600),
            // Others could read it, and now it has a password in it.
            (0o644, true, 0o600),
        ] {
            fs::write(&file, "old").unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(before)).unwrap();
            replace_with(&file, b"new", secret).unwrap();
            let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, after, "{before:o}, secret: {secret}");
            assert_eq!(fs::read_to_string(&file).unwrap(), "new");
        }
        fs::remove_file(&file).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn a_file_keeps_its_access_list() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-acl-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        // Prints the access list of `path`, or changes it.
        let icacls = |path: &Path, options: &[&str]| {
            let mut command = std::process::Command::new("icacls");
            let output = command.arg(path).args(options).output().unwrap();
            assert!(output.status.success(), "{options:?}: {output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        // Every file in the folder gets this entry.
        icacls(&dir, &["/grant", "*S-1-1-0:(OI)(CI)F"]);
        let file = dir.join("till.txt");
        // An entry besides that, and a list without those of the folder.
        for options in [
            &["/grant", "*S-1-5-32-545:R"][..],
            &["/inheritance:r", "/grant:r", "*S-1-1-0:F"],
        ] {
            let _ = fs::remove_file(&file);
            for text in ["first", "second"] {
                replace(&file, text).unwrap();
                assert!(!has_own_access_list(&file), "{}", icacls(&file, &[]));
            }
            icacls(&file, options);
            let own = icacls(&file, &[]);
            assert!(has_own_access_list(&file), "{own}");
            replace_with(&file, b"third", true).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), "third");
            assert_eq!(icacls(&file, &[]), own);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_device_is_written_and_not_replaced() {
        let device = if cfg!(windows) { "NUL" } else { "/dev/null" };
        replace(Path::new(device), "text").unwrap();
        // The temporary file would be in the current folder on Windows.
        let left = |entry: io::Result<fs::DirEntry>| {
            entry.unwrap().file_name().to_string_lossy().starts_with("NUL")
        };
        assert!(!fs::read_dir(".").unwrap().any(left));
    }

    #[test]
    fn a_file_has_a_size_limit() {
        let file = std::env::temp_dir().join(format!("wrongta-tool-read-{}", std::process::id()));
        fs::write(&file, [b'x'; 100]).unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(read(path, 100).unwrap().len(), 100);
        assert!(read(path, 99).unwrap_err().message.contains("larger"));
        fs::remove_file(&file).unwrap();
        assert!(read(path, 100).unwrap_err().message.contains(path));
    }
}
