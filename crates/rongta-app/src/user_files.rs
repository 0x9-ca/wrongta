//! Profile directories can be redirected by any program running as the user.
//!
//! A saved profile is the only copy of values the printer cannot report
//! back (network settings, the Wi-Fi key). A save therefore writes a new
//! file in the same folder, flushes it and renames it over the old one, so a
//! full disk, a crash or a second program that reads at the same time finds
//! either the old or the new content, never a part of it. [`update`]
//! also keeps a copy of a file whose content would otherwise be lost, and
//! lets one program at a time read, change and replace a profile.

use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub enum WriteMode<'a> {
    /// Write into the existing file. A failed write loses the old content,
    /// so this is only for files that can be created again.
    Direct,
    /// Write `temporary` in the same folder, then rename it over the file.
    /// With ordinary user rights in an elevated program the name of the
    /// temporary file is chosen here instead and it is always removed.
    Replace {
        temporary: &'a Path,
        remove_on_failure: bool,
    },
    /// Like `Replace`, with a temporary name that no other program and no
    /// other thread uses, removed on every failure.
    Atomic,
    /// Create the file. A file that exists already, also one that appears at
    /// the last moment, stays as it is and gives an error of the kind
    /// [`io::ErrorKind::AlreadyExists`].
    New,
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

impl WriteError {
    fn new(message: String) -> Self {
        WriteError {
            source: io::Error::other(message.clone()),
            message,
        }
    }

    fn create(dir: &Path, source: io::Error) -> Self {
        WriteError {
            message: format!("cannot create {}: {source}", dir.display()),
            source,
        }
    }

    fn write(target: &Path, source: io::Error) -> Self {
        WriteError {
            message: format!("cannot write {}: {source}", target.display()),
            source,
        }
    }
}

pub fn write(dir: &Path, path: &Path, text: &str, mode: WriteMode<'_>) -> Result<(), WriteError> {
    with_user_rights(|rights| rights.write(dir, path, text, mode)).map_err(WriteError::new)?
}

/// Largest settings file that is read. A profile has less than 2 KB.
pub(crate) const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Most copies kept of one settings file (`<name>.bak-1` to `.bak-5`).
pub const MAX_BACKUPS: u32 = 5;

/// The file in the settings folder whose lock lets one save at a time read
/// and replace a profile. The empty file stays there. A file that is left
/// over holds nobody up: the operating system releases the lock when the
/// program that holds it ends, also when it crashes.
pub(crate) const LOCK_FILE: &str = ".lock";

/// Longest wait for the save of another program. A save takes milliseconds,
/// and the printer property page waits on the thread of its window.
const LOCK_WAIT: Duration = Duration::from_secs(3);

/// What [`update`] writes.
pub(crate) struct Replacement {
    pub(crate) text: String,
    /// Keep a copy of the old content, because the new text does not carry
    /// everything the old one held.
    pub(crate) keep_old: bool,
}

/// Replace the settings file `path` in `dir` with what `plan` makes of its
/// current content (`None` when there is no file yet).
///
/// Nothing is written when the current content cannot be read (its values
/// would be lost unseen), when `plan` refuses, or when the copy that `plan`
/// asks for cannot be stored. Returns the path of that copy.
///
/// Other calls of this function for the same folder, in this program or
/// another one, wait until this one is done, so none of them starts from
/// content that is about to be replaced. After [`LOCK_WAIT`] a waiting call
/// gives up with an error and writes nothing.
///
/// The content is read with the rights the file is written with. An elevated
/// program must not copy a file that only administrators may read into the
/// user's folder.
pub(crate) fn update(
    dir: &Path,
    path: &Path,
    plan: impl FnOnce(Option<&[u8]>) -> Result<Replacement, String>,
) -> Result<Option<PathBuf>, WriteError> {
    with_user_rights(|rights| rights.update(dir, path, plan)).map_err(WriteError::new)?
}

/// Read a settings file of at most [`MAX_FILE_BYTES`]. Links are followed.
pub(crate) fn read(path: &Path) -> io::Result<Vec<u8>> {
    let file = retry_while_held(|| {
        // Opening a pipe would wait for its other end.
        if !fs::metadata(path)?.is_file() {
            return Err(io::Error::other("it is not a regular file"));
        }
        File::open(path)
    })?;
    read_limited(file)
}

/// Read a text file that the user named, for example a saved setup. Files
/// over 1 MiB are refused.
pub fn read_text(path: &Path) -> io::Result<String> {
    String::from_utf8(read(path)?).map_err(|_| {
        let reason = "it is not UTF-8 text; save it as UTF-8";
        io::Error::new(io::ErrorKind::InvalidData, reason)
    })
}

/// Lock `file` against every other handle, waiting for at most `timeout`.
/// `false` when another program still has the lock then.
pub fn lock_within(file: &File, timeout: Duration) -> io::Result<bool> {
    let start = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::Error(e)) => return Err(e),
            Err(TryLockError::WouldBlock) => {}
        }
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}

/// Open the lock file `path`, or create it. Reading is enough for a lock, so
/// a file that belongs to another account serves as well.
fn open_lock_file(path: &Path) -> io::Result<File> {
    // Opening a pipe would wait for its other end.
    if fs::metadata(path).is_ok_and(|info| !info.is_file()) {
        return Err(io::Error::other("it is not a regular file"));
    }
    File::open(path).or_else(|_| {
        File::options().write(true).create(true).truncate(false).open(path)
    })
}

fn read_limited(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::other("it is too large to be a settings file"));
    }
    Ok(bytes)
}

/// `path` with `suffix` added to its file name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Write everything and wait until it is on the disk: a rename can reach
/// the disk before the content, which would leave an empty file after a
/// power failure.
fn write_and_sync(file: &mut File, contents: &[u8]) -> io::Result<()> {
    file.write_all(contents)?;
    file.sync_all()
}

/// Run `work` again for up to a third of a second while Windows refuses
/// because of another program: a virus scanner or indexer holds a file that
/// was just written, or a save replaces the file at this moment.
fn retry_while_held<T>(work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    let held = |e: &io::Error| {
        cfg!(windows)
            && matches!(
                e.raw_os_error(),
                Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
            )
    };
    retry_while(held, work)
}

/// Run `work` up to six times while it fails with an error that `passing`
/// accepts.
fn retry_while<T>(
    passing: impl Fn(&io::Error) -> bool,
    mut work: impl FnMut() -> io::Result<T>,
) -> io::Result<T> {
    let mut pause = Duration::from_millis(10);
    loop {
        match work() {
            Err(e) if passing(&e) && pause.as_millis() <= 160 => {
                std::thread::sleep(pause);
                pause *= 2;
            }
            result => return result,
        }
    }
}

fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    retry_while_held(|| fs::rename(from, to))
}

/// Write `contents` to a new file next to `target` and rename it over
/// `target`. `create` must fail when the file exists.
fn replace_file(
    target: &Path,
    contents: &[u8],
    create: impl Fn(&Path) -> io::Result<File>,
) -> io::Result<()> {
    // The process ID separates programs and the counter separates threads.
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // A crashed program can leave a file with the same name behind.
    const ATTEMPTS: u32 = 16;
    let mut attempt = 0;
    let (temporary, mut file) = loop {
        attempt += 1;
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = with_suffix(target, &format!(".tmp-{}-{number}", std::process::id()));
        match create(&name) {
            Ok(file) => break (name, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < ATTEMPTS => {}
            Err(e) => return Err(e),
        }
    };
    let written = write_and_sync(&mut file, contents);
    drop(file);
    let result = written.and_then(|()| rename_over(&temporary, target));
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// Remove temporary files that a killed program left next to `target`. They
/// hold a whole profile with the Wi-Fi key. Only old ones: a recent one can
/// belong to a save in another program. Errors do not matter, and with
/// reduced rights nothing is removed.
fn remove_left_over(target: &Path) {
    const OLD: Duration = Duration::from_secs(10 * 60);
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return;
    };
    let prefix = format!("{}.tmp-", name.to_string_lossy());
    let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let numbered = entry
            .file_name()
            .to_string_lossy()
            .strip_prefix(&prefix)
            .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        let old = || {
            let info = entry.metadata().ok()?;
            let age = info.modified().ok()?.elapsed().ok()?;
            Some(info.is_file() && age >= OLD)
        };
        if numbered && old() == Some(true) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

enum Rights {
    Ordinary,
    #[cfg(windows)]
    Reduced,
}

/// The settings folder, opened with the rights that apply to it.
enum Folder {
    Ordinary,
    #[cfg(windows)]
    Reduced(win::Local),
}

impl Folder {
    /// Keep other saves in `dir` out until the returned file is dropped.
    ///
    /// `None` where no lock can be had, for example on a network drive
    /// without locks or in a folder that takes no new files. The save goes on
    /// in that case: it can still work, and only a save in another program at
    /// the same moment could then be lost.
    fn lock(&self, dir: &Path) -> io::Result<Option<File>> {
        let path = dir.join(LOCK_FILE);
        let file = match self {
            Self::Ordinary => open_lock_file(&path),
            #[cfg(windows)]
            Self::Reduced(folder) => folder.open_checked(&path, true),
        };
        let Ok(file) = file else { return Ok(None) };
        match lock_within(&file, LOCK_WAIT) {
            Ok(true) => Ok(Some(file)),
            Ok(false) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "another program is saving settings at this moment, so nothing was saved. Save \
                 again. If that does not help, close the other Wrongta windows and the printer \
                 properties, then save again",
            )),
            Err(_) => Ok(None),
        }
    }

    /// The content of `path`, `None` when it does not exist.
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        let result = match self {
            Self::Ordinary => read(path),
            #[cfg(windows)]
            Self::Reduced(folder) => folder.read(path),
        };
        match result {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            result => result.map(Some),
        }
    }

    fn replace(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
        match self {
            Self::Ordinary => {
                // A link stays a link: its target is replaced, as a direct
                // write would do.
                let followed;
                let target = match fs::symlink_metadata(path) {
                    Ok(info) if info.is_symlink() => {
                        followed = fs::canonicalize(path)?;
                        &followed
                    }
                    _ => path,
                };
                let old = fs::metadata(target).ok();
                if old.as_ref().is_some_and(|m| m.permissions().readonly()) {
                    // A rename could replace it all the same.
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "the file is read-only",
                    ));
                }
                remove_left_over(target);
                replace_file(target, contents, |name| create_like(name, old.as_ref()))
            }
            #[cfg(windows)]
            Self::Reduced(folder) => folder.replace(path, contents),
        }
    }

    /// Create `path` with `contents`, as readable as `original` is. Fails
    /// when `path` exists.
    fn create(&self, path: &Path, contents: &[u8], original: &Path) -> io::Result<()> {
        let mut file = match self {
            Self::Ordinary => create_like(path, fs::metadata(original).ok().as_ref())?,
            #[cfg(windows)]
            Self::Reduced(folder) => folder.create_new(path)?,
        };
        let result = write_and_sync(&mut file, contents);
        drop(file);
        if result.is_err() {
            self.remove(path);
        }
        result
    }

    /// Remove a file this program has just created.
    fn remove(&self, path: &Path) {
        match self {
            Self::Ordinary => drop(fs::remove_file(path)),
            #[cfg(windows)]
            Self::Reduced(folder) => folder.remove(path),
        }
    }

    fn modified(&self, path: &Path) -> io::Result<std::time::SystemTime> {
        match self {
            Self::Ordinary => fs::metadata(path)?.modified(),
            #[cfg(windows)]
            Self::Reduced(folder) => folder.modified(path),
        }
    }

    /// Store `contents`, the current content of `path`, as `<name>.bak-N`
    /// and return that path. A copy with the same content is used again. When
    /// every number is taken the oldest copy is replaced.
    fn keep_copy(&self, path: &Path, contents: &[u8]) -> io::Result<PathBuf> {
        let slots = (1..=MAX_BACKUPS).map(|n| with_suffix(path, &format!(".bak-{n}")));
        let mut free = Vec::new();
        let mut oldest = None;
        for slot in slots {
            match self.read(&slot) {
                Ok(None) => free.push(slot),
                Ok(Some(copy)) if copy == contents => return Ok(slot),
                Ok(Some(_)) => {
                    let time = self.modified(&slot)?;
                    if oldest.as_ref().is_none_or(|(t, _)| time < *t) {
                        oldest = Some((time, slot));
                    }
                }
                // Not a file this program stored. Leave it alone.
                Err(_) => {}
            }
        }
        for slot in free {
            match self.create(&slot, contents, path) {
                // Another program took the number since the check.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                result => return result.map(|()| slot),
            }
        }
        let (_, slot) = oldest.ok_or_else(|| io::Error::other("no name is free for the copy"))?;
        self.replace(&slot, contents)?;
        Ok(slot)
    }
}

/// Create a new file with the access rights of an existing one. Elsewhere
/// than on Unix the folder decides who may read it.
fn create_like(path: &Path, like: Option<&fs::Metadata>) -> io::Result<File> {
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(like) = like {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = like.permissions().mode() & 0o777;
        let file = options.mode(mode).open(path)?;
        // The process's file mode mask can have removed bits.
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        return Ok(file);
    }
    #[cfg(not(unix))]
    let _ = like;
    options.open(path)
}

impl Rights {
    fn folder(&self, dir: &Path) -> Result<Folder, WriteError> {
        match self {
            Self::Ordinary => fs::create_dir_all(dir).map(|()| Folder::Ordinary),
            #[cfg(windows)]
            Self::Reduced => win::Local::create(dir).map(Folder::Reduced),
        }
        .map_err(|e| WriteError::create(dir, e))
    }

    fn write(
        &self,
        dir: &Path,
        path: &Path,
        text: &str,
        mode: WriteMode<'_>,
    ) -> Result<(), WriteError> {
        let contents = text.as_bytes();
        let folder = self.folder(dir)?;
        match (&folder, mode) {
            (_, WriteMode::New) => folder.create(path, contents, path),
            #[cfg(windows)]
            (Folder::Reduced(folder), WriteMode::Direct) => folder.write(path, contents),
            (Folder::Ordinary, WriteMode::Direct) => fs::write(path, contents),
            (
                Folder::Ordinary,
                WriteMode::Replace {
                    temporary,
                    remove_on_failure,
                },
            ) => {
                let clean = |e| {
                    if remove_on_failure {
                        let _ = fs::remove_file(temporary);
                    }
                    e
                };
                File::create(temporary)
                    .and_then(|mut file| write_and_sync(&mut file, contents))
                    .map_err(|e| WriteError::write(temporary, clean(e)))?;
                rename_over(temporary, path).map_err(clean)
            }
            _ => folder.replace(path, contents),
        }
        .map_err(|e| WriteError::write(path, e))
    }

    fn update(
        &self,
        dir: &Path,
        path: &Path,
        plan: impl FnOnce(Option<&[u8]>) -> Result<Replacement, String>,
    ) -> Result<Option<PathBuf>, WriteError> {
        let folder = self.folder(dir)?;
        let _lock = folder.lock(dir).map_err(|source| WriteError {
            message: source.to_string(),
            source,
        })?;
        let old = folder.read(path).map_err(|source| WriteError {
            message: format!(
                "cannot read the settings already saved in {} ({source}), so they were not \
                 replaced. Close the program that uses the file, or move the file to another \
                 folder, then save again",
                path.display()
            ),
            source,
        })?;
        let new = plan(old.as_deref()).map_err(WriteError::new)?;
        let copy = match &old {
            Some(old) if new.keep_old => {
                Some(folder.keep_copy(path, old).map_err(|source| WriteError {
                    message: format!(
                        "cannot keep a copy of {} ({source}), so it was not replaced",
                        path.display()
                    ),
                    source,
                })?)
            }
            _ => None,
        };
        folder
            .replace(path, new.text.as_bytes())
            .map_err(|e| WriteError::write(path, e))?;
        Ok(copy)
    }
}

/// Whether a write must give up the administrator rights of this process:
/// only when the process has them while other programs of the same user run
/// without (a split token). `elevation` is the `TokenElevationType` of the
/// process, `None` when the thread already acts with a token of its own.
#[cfg(any(windows, test))]
fn needs_reduced_rights(elevation: Option<i32>) -> bool {
    elevation.is_some_and(crate::elevate::is_split_token)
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

        /// Refuse a file that is a link or not on a local disk.
        fn check_file(file: &File) -> Result<()> {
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
            local_path(file).map(drop)
        }

        /// Open the file itself for writing, never the target of a link.
        pub(super) fn open_checked(&self, path: &Path, create: bool) -> Result<File> {
            let file = File::options()
                .write(true)
                .access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES)
                .create(create)
                .truncate(false)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
                .open(self.child(path)?)?;
            Self::check_file(&file)?;
            Ok(file)
        }

        pub(super) fn write(&self, path: &Path, contents: &[u8]) -> Result<()> {
            let mut file = self.open_checked(path, true)?;
            // Shorten the file only after the write, so that it is never empty.
            file.write_all(contents)?;
            file.set_len(contents.len() as u64)
        }

        pub(super) fn read(&self, path: &Path) -> Result<Vec<u8>> {
            let path = self.child(path)?;
            let file = super::retry_while_held(|| {
                File::options()
                    .read(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&path)
            })?;
            Self::check_file(&file)?;
            super::read_limited(file)
        }

        /// Create a file in this folder. Fails when it exists.
        pub(super) fn create_new(&self, path: &Path) -> Result<File> {
            let path = self.child(path)?;
            let file = File::options()
                .write(true)
                .access_mode(GENERIC_WRITE | FILE_READ_ATTRIBUTES)
                .create_new(true)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)?;
            if let Err(e) = Self::check_file(&file) {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(e);
            }
            Ok(file)
        }

        /// Replace `path` with a new file. The same checks as for a direct
        /// write come first: the existing file must not be a link and the
        /// user must be allowed to write it. A link that takes its place
        /// after the check is replaced itself, never followed, and the open
        /// folder handles keep every part of the path in place.
        pub(super) fn replace(&self, path: &Path, contents: &[u8]) -> Result<()> {
            match self.open_checked(path, false) {
                // Close it: Windows can refuse to replace an open file.
                Ok(file) => drop(file),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            super::replace_file(&self.child(path)?, contents, |name| self.create_new(name))
        }

        pub(super) fn remove(&self, path: &Path) {
            if let Ok(path) = self.child(path) {
                let _ = fs::remove_file(path);
            }
        }

        pub(super) fn modified(&self, path: &Path) -> Result<std::time::SystemTime> {
            fs::symlink_metadata(self.child(path)?)?.modified()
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
        // A property page host may deny access to its process token, so ask
        // for its type only when the thread has no token of its own.
        let thread = thread_token()?.is_some();
        let elevation = if thread {
            None
        } else {
            Some(crate::elevate::elevation_type().map_err(Error::other)?)
        };
        if super::needs_reduced_rights(elevation) {
            reduced(work)
        } else {
            Ok(work(&Rights::Ordinary))
        }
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
        use crate::user_files::{with_user_rights, Replacement, WriteMode, LOCK_FILE};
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
            // Runners have User Account Control off, so this is usually 1
            // and the decision itself is covered by the host test.
            println!(
                "The token elevation type is {}.",
                crate::elevate::elevation_type().unwrap()
            );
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
            let linked_lock = temp.0.join("linked-lock");
            fs::create_dir(&linked_lock).unwrap();
            symlink_file(protected.0.join("lock"), linked_lock.join(LOCK_FILE)).unwrap();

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

                // Atomic saves and the copies of replaced files.
                let atomic = temp.0.join("atomic");
                let copy = temp.0.join("atomic.bak-1");
                rights
                    .write(&temp.0, &atomic, "first", WriteMode::Atomic)
                    .unwrap();
                assert_user_owner(&atomic);
                let kept = rights
                    .update(&temp.0, &atomic, |old| {
                        assert_eq!(old, Some(&b"first"[..]));
                        Ok(Replacement { text: "second".into(), keep_old: true })
                    })
                    .unwrap();
                assert_eq!(kept.as_deref(), Some(copy.as_path()));
                assert_eq!(fs::read(&atomic).unwrap(), b"second");
                assert_eq!(fs::read(&copy).unwrap(), b"first");
                assert_user_owner(&copy);
                assert_user_owner(&temp.0.join(LOCK_FILE));
                // A lock file that is a link is not followed, and the save
                // works without the lock.
                let profile = linked_lock.join("profile");
                rights
                    .update(&linked_lock, &profile, |_| {
                        Ok(Replacement { text: "new".into(), keep_old: false })
                    })
                    .unwrap();
                assert_eq!(fs::read(&profile).unwrap(), b"new");
                assert!(linked_lock.join(LOCK_FILE).is_symlink());
                assert_eq!(contents(&protected.0), original);
                for link in [&local_link, &share_link] {
                    let error = rights
                        .update(&temp.0, link, |_| panic!("The link was read."))
                        .unwrap_err();
                    assert_eq!(error.source.to_string(), "the file is a link");
                    let error = rights
                        .write(&temp.0, link, "changed", WriteMode::Atomic)
                        .unwrap_err();
                    assert_eq!(error.source.to_string(), "the file is a link");
                    assert!(link.is_symlink());
                    assert_eq!(contents(&protected.0), original);
                }
                let error = rights
                    .write(&share, &share.join("new"), "changed", WriteMode::Atomic)
                    .unwrap_err();
                assert_eq!(error.source.to_string(), LOCAL_ONLY);
                let left: Vec<_> = fs::read_dir(&temp.0)
                    .unwrap()
                    .map(|entry| entry.unwrap().file_name())
                    .filter(|name| name.to_string_lossy().contains(".tmp-"))
                    .collect();
                assert!(left.is_empty(), "{left:?}");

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
    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn create(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("wrongta-files-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// The files in the folder, without the lock file.
        fn names(&self) -> Vec<String> {
            let mut names: Vec<String> = fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != LOCK_FILE)
                .collect();
            names.sort();
            names
        }

        /// Save `text` and keep a copy of the old content.
        fn save(&self, path: &Path, text: &str) -> Result<Option<PathBuf>, WriteError> {
            update(&self.0, path, |_| {
                Ok(Replacement {
                    text: text.into(),
                    keep_old: true,
                })
            })
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let result = fs::remove_dir_all(&self.0);
            if !std::thread::panicking() {
                result.unwrap();
            }
        }
    }

    #[test]
    fn saves_at_the_same_moment_wait_for_each_other() {
        let dir = Directory::create("together");
        let path = dir.0.join("list");
        let count = |old: Option<&[u8]>| old.map_or(0, <[u8]>::len);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..5 {
                        update(&dir.0, &path, |old| {
                            let text = "x".repeat(count(old) + 1);
                            // Without the lock another thread would read the
                            // same content in this time.
                            std::thread::sleep(Duration::from_millis(5));
                            Ok(Replacement { text, keep_old: false })
                        })
                        .unwrap();
                    }
                });
            }
        });
        assert_eq!(fs::read(&path).unwrap().len(), 20);
        assert_eq!(dir.names(), ["list"]);
    }

    #[test]
    fn a_save_does_not_wait_forever_for_another_one() {
        let dir = Directory::create("held");
        let path = dir.0.join("profile");
        // Left over from a program that is gone: nobody holds the lock.
        fs::write(dir.0.join(LOCK_FILE), "").unwrap();
        dir.save(&path, "first").unwrap();

        let holder = File::open(dir.0.join(LOCK_FILE)).unwrap();
        holder.try_lock().unwrap();
        let start = Instant::now();
        let error = update(&dir.0, &path, |_| panic!("read without the lock")).unwrap_err();
        assert!(start.elapsed() >= LOCK_WAIT);
        assert!(error.message.contains("nothing was saved"), "{}", error.message);
        assert_eq!(fs::read(&path).unwrap(), b"first");
        assert_eq!(dir.names(), ["profile"]);
        drop(holder);
        dir.save(&path, "second").unwrap();
    }

    #[test]
    fn a_save_works_where_no_lock_can_be_had() {
        let dir = Directory::create("no-lock");
        let path = dir.0.join("profile");
        fs::create_dir(dir.0.join(LOCK_FILE)).unwrap();
        dir.save(&path, "new").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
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
            for mode in [
                WriteMode::Direct,
                replace(true),
                replace(false),
                WriteMode::Atomic,
            ] {
                for text in ["original", "new"] {
                    Rights::Ordinary.write(&dir, &target, text, mode).unwrap();
                    assert_eq!(fs::read(&target).unwrap(), text.as_bytes());
                    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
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
    fn a_new_file_never_replaces_another() {
        let root = Directory::create("new");
        let path = root.0.join("report.txt");
        write(&root.0, &path, "first", WriteMode::New).unwrap();
        let error = write(&root.0, &path, "second", WriteMode::New).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(read_text(&path).unwrap(), "first");
        assert_eq!(root.names(), ["report.txt"]);
    }

    #[test]
    fn only_text_files_are_read_as_text() {
        let root = Directory::create("text");
        let path = root.0.join("setup.txt");
        assert_eq!(
            read_text(&path).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        fs::write(&path, b"key=\xFF").unwrap();
        assert!(read_text(&path).unwrap_err().to_string().contains("UTF-8"));
        assert!(read_text(&root.0).is_err());
    }

    #[test]
    fn returns_work_value() {
        assert_eq!(with_user_rights(|_| 42), Ok(42));
    }

    #[test]
    fn preserves_work_error() {
        assert_eq!(with_user_rights(|_| Err::<(), _>(17)), Ok(Err(17)));
    }

    /// The values of `TokenElevationType` in winnt.h. Only the full token of
    /// a split pair gives up its rights, and never while the thread already
    /// acts as somebody else.
    #[test]
    fn only_a_split_token_gives_up_administrator_rights() {
        const DEFAULT: i32 = 1;
        const FULL: i32 = 2;
        const LIMITED: i32 = 3;
        assert!(needs_reduced_rights(Some(FULL)));
        assert!(!needs_reduced_rights(Some(DEFAULT)));
        assert!(!needs_reduced_rights(Some(LIMITED)));
        assert!(!needs_reduced_rights(None));
    }

    #[test]
    fn a_failed_atomic_save_leaves_the_folder_as_it_was() {
        let dir = Directory::create("failed");
        // A folder in place of the file: the rename fails after the write.
        let target = dir.0.join("profile.ini");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("inside"), b"kept").unwrap();
        write(&dir.0, &target, "new", WriteMode::Atomic).unwrap_err();
        assert_eq!(dir.names(), ["profile.ini"]);
        assert_eq!(fs::read(target.join("inside")).unwrap(), b"kept");
    }

    /// Writing to /dev/full fails like writing to a full disk.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_full_disk_keeps_the_old_file_and_removes_the_temporary_one() {
        let dir = Directory::create("full");
        let target = dir.0.join("profile.ini");
        fs::write(&target, b"old").unwrap();
        let temporary = dir.0.join("temporary");
        std::os::unix::fs::symlink("/dev/full", &temporary).unwrap();
        let mode = WriteMode::Replace {
            temporary: &temporary,
            remove_on_failure: true,
        };
        let error = write(&dir.0, &target, "new", mode).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::StorageFull);
        assert_eq!(dir.names(), ["profile.ini"]);
        assert_eq!(fs::read(&target).unwrap(), b"old");

        // The same for a temporary file with a name chosen here.
        let error = replace_file(&target, b"new", |name| {
            std::os::unix::fs::symlink("/dev/full", name)?;
            File::options().write(true).open(name)
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::StorageFull);
        assert_eq!(dir.names(), ["profile.ini"]);
        assert_eq!(fs::read(&target).unwrap(), b"old");
    }

    #[test]
    fn a_reader_never_sees_a_part_of_a_save() {
        let dir = Directory::create("reader");
        let target = dir.0.join("profile.ini");
        let texts = ["a".repeat(3000), "b".repeat(5000)];
        write(&dir.0, &target, &texts[0], WriteMode::Atomic).unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    // Windows can refuse to open a file during the rename.
                    let bytes = match read(&target) {
                        Err(_) if cfg!(windows) => continue,
                        bytes => bytes.unwrap(),
                    };
                    let text = String::from_utf8(bytes).unwrap();
                    assert!(texts.contains(&text), "{} bytes", text.len());
                }
            });
            // Two writers, as the GUI and the CLI can be.
            let writers = [0, 1].map(|n: usize| {
                let (dir, target, texts) = (&dir.0, &target, &texts);
                scope.spawn(move || {
                    for i in 0..100 {
                        write(dir, target, &texts[(i + n) % 2], WriteMode::Atomic).unwrap();
                    }
                })
            });
            for writer in writers {
                writer.join().unwrap();
            }
            done.store(true, Ordering::Relaxed);
        });
        assert_eq!(dir.names(), ["profile.ini"]);
    }

    #[test]
    fn a_file_that_is_held_for_a_moment_is_tried_again() {
        let run = |failures: u32, kind: io::ErrorKind| {
            let mut calls = 0;
            let result = retry_while(
                |e| e.kind() == io::ErrorKind::PermissionDenied,
                || {
                    calls += 1;
                    if calls <= failures { Err(kind.into()) } else { Ok(calls) }
                },
            );
            (result.map_err(|e| e.kind()), calls)
        };
        let held = io::ErrorKind::PermissionDenied;
        assert_eq!(run(0, held), (Ok(1), 1));
        assert_eq!(run(2, held), (Ok(3), 3));
        // Bounded, and other errors are final.
        assert_eq!(run(u32::MAX, held), (Err(held), 6));
        assert_eq!(run(1, io::ErrorKind::NotFound), (Err(io::ErrorKind::NotFound), 1));
    }

    #[test]
    fn copies_are_numbered_and_bounded() {
        let dir = Directory::create("copies");
        let target = dir.0.join("profile.ini");
        // Nothing to copy yet.
        assert_eq!(dir.save(&target, "0").unwrap(), None);
        for n in 1..=MAX_BACKUPS {
            let copy = dir.save(&target, &n.to_string()).unwrap().unwrap();
            assert_eq!(copy, dir.0.join(format!("profile.ini.bak-{n}")));
            assert_eq!(fs::read_to_string(copy).unwrap(), (n - 1).to_string());
        }
        // The same content is not copied twice.
        fs::write(&target, b"2").unwrap();
        let copy = dir.save(&target, "x").unwrap().unwrap();
        assert_eq!(copy, dir.0.join("profile.ini.bak-3"));
        // Every number is taken: the oldest copy makes room.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        File::options()
            .write(true)
            .open(dir.0.join("profile.ini.bak-4"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let copy = dir.save(&target, "y").unwrap().unwrap();
        assert_eq!(copy, dir.0.join("profile.ini.bak-4"));
        assert_eq!(fs::read(copy).unwrap(), b"x");
        assert_eq!(dir.names().len(), 1 + MAX_BACKUPS as usize);
    }

    #[test]
    fn a_save_removes_old_temporary_files_of_the_same_profile() {
        let dir = Directory::create("left-over");
        let hour_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        for (name, time) in [
            // Versions 0.4.0 and later.
            ("profile.ini.tmp-4242", Some(hour_ago)),
            ("profile.ini.tmp-4242-7", Some(hour_ago)),
            ("profile.ini.tmp-1", None),
            ("profile.ini.tmp-mine", Some(hour_ago)),
            ("other.ini.tmp-4242", Some(hour_ago)),
        ] {
            let file = File::create(dir.0.join(name)).unwrap();
            if let Some(time) = time {
                file.set_modified(time).unwrap();
            }
        }
        dir.save(&dir.0.join("profile.ini"), "new").unwrap();
        assert_eq!(
            dir.names(),
            ["other.ini.tmp-4242", "profile.ini", "profile.ini.tmp-1", "profile.ini.tmp-mine"]
        );
    }

    #[test]
    fn a_save_without_its_copy_or_against_the_plan_changes_nothing() {
        let dir = Directory::create("refused");
        let target = dir.0.join("profile.ini");
        fs::write(&target, b"old").unwrap();
        // Something else has every name a copy could get.
        for n in 1..=MAX_BACKUPS {
            fs::create_dir(dir.0.join(format!("profile.ini.bak-{n}"))).unwrap();
        }
        let message = String::from(dir.save(&target, "new").unwrap_err());
        assert!(message.contains("cannot keep a copy"), "{message}");
        assert_eq!(fs::read(&target).unwrap(), b"old");

        let error = update(&dir.0, &target, |old| {
            assert_eq!(old, Some(&b"old"[..]));
            Err("no".into())
        })
        .unwrap_err();
        assert_eq!(String::from(error), "no");
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(dir.names().len(), 1 + MAX_BACKUPS as usize);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_never_replaced() {
        let dir = Directory::create("unreadable");
        let target = dir.0.join("profile.ini");
        let refused = |target: &Path| {
            let result = update(&dir.0, target, |_| panic!("The file was read."));
            let message = String::from(result.unwrap_err());
            assert!(message.contains("not replaced"), "{message}");
        };
        fs::create_dir(&target).unwrap();
        refused(&target);
        // Found out before it is opened: opening a pipe would hang.
        assert_eq!(read(&target).unwrap_err().to_string(), "it is not a regular file");
        let large = dir.0.join("large.ini");
        fs::write(&large, vec![b'\n'; MAX_FILE_BYTES as usize + 1]).unwrap();
        refused(&large);
        assert_eq!(
            fs::metadata(&large).unwrap().len(),
            MAX_FILE_BYTES + 1
        );
        assert_eq!(dir.names(), ["large.ini", "profile.ini"]);
    }

    #[test]
    fn a_read_only_file_is_not_replaced() {
        let dir = Directory::create("read-only");
        let target = dir.0.join("profile.ini");
        fs::write(&target, b"old").unwrap();
        let writable = fs::metadata(&target).unwrap().permissions();
        let mut read_only = writable.clone();
        read_only.set_readonly(true);
        fs::set_permissions(&target, read_only).unwrap();
        let error = write(&dir.0, &target, "new", WriteMode::Atomic).unwrap_err();
        assert_eq!(error.source.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&target).unwrap(), b"old");
        fs::set_permissions(&target, writable).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_and_access_rights_survive_a_save() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = Directory::create("links");
        let real = dir.0.join("real.ini");
        let link = dir.0.join("profile.ini");
        fs::write(&real, b"old").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&real, &link).unwrap();
        let copy = dir.save(&link, "new").unwrap().unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        // Both can hold the Wi-Fi key.
        for path in [&real, &copy] {
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
}
