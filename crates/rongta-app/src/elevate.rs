//! Run a program as administrator (the UAC prompt) and wait for it.
//!
//! The GUI uses this to change the queue settings for every user through
//! `wrongta-tool queue-settings ... --all-users`, which needs the Manage
//! Printers right. The installation must pass the same checks as the GUI.
//!
//! The command that Windows runs for the `runas` verb comes from the file
//! type settings, which every program of the user can change for that user.
//! An elevated GUI therefore starts the checked file directly, and otherwise
//! the machine's own `exefile` entry is passed to Windows.
//!
//! [`run_account`] tells whether an elevated program runs as another account
//! than the signed-in user and so has other settings.

use std::time::Duration;

/// Longest wait for the elevated program once it started. The tool itself
/// can wait 2 minutes for the connection to WMI and then 30 seconds for each
/// property.
pub const WAIT: Duration = Duration::from_secs(300);

/// `arg` quoted for a Windows command line, so that `CommandLineToArgvW`
/// gives back exactly `arg`. Arguments with NUL or other control characters
/// are refused.
pub fn quote_arg(arg: &str) -> Result<String, String> {
    if arg.chars().any(char::is_control) {
        return Err("an argument contains a control character".into());
    }
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return Ok(arg.to_string());
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat('\\').take(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat('\\').take(backslashes));
                out.push(c);
                backslashes = 0;
            }
        }
    }
    out.extend(std::iter::repeat('\\').take(backslashes * 2));
    out.push('"');
    Ok(out)
}

/// The command line (without the program) for `args`.
pub fn command_line(args: &[&str]) -> Result<String, String> {
    Ok(args
        .iter()
        .map(|a| quote_arg(a))
        .collect::<Result<Vec<_>, _>>()?
        .join(" "))
}

/// Whether a `TOKEN_ELEVATION_TYPE` is the administrator half of a split
/// token (`TokenElevationTypeFull`).
#[cfg(any(windows, test))]
pub(crate) fn is_split_token(elevation_type: i32) -> bool {
    const FULL: i32 = 2;
    #[cfg(windows)]
    const _: () = assert!(FULL == windows_sys::Win32::Security::TokenElevationTypeFull);
    elevation_type == FULL
}

#[cfg(windows)]
pub(crate) use win::elevation_type;
#[cfg(windows)]
pub use win::{is_elevated, run_account, run_elevated};

/// Whether this program must leave files in the user's profile alone. Every
/// program of the user can change that folder. While this one has
/// administrator rights and the others do not, one of them could redirect the
/// folder and have other files read or changed. Without a split token (UAC
/// off) they all have the same rights.
pub fn user_files_blocked() -> bool {
    #[cfg(windows)]
    return elevation_type().map_or(true, is_split_token);
    #[cfg(not(windows))]
    false
}

/// Elevation needs Windows.
#[cfg(not(windows))]
pub fn run_elevated(_args: &[&str]) -> Result<(u32, String), String> {
    Err("running as administrator is only possible on Windows".into())
}

/// Accounts are only compared on Windows.
#[cfg(not(windows))]
pub fn run_account() -> Result<RunAccount, String> {
    Err("the account of this program is only known on Windows".into())
}

/// The account this program runs as, see [`run_account`].
///
/// Settings and per-user queue settings belong to the account of the
/// process. "Run as administrator" usually keeps the account, but it changes
/// when a standard user enters the password of an administrator, and with
/// the Administrator protection of Windows 11, which elevates into a hidden
/// account of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAccount {
    /// This process has administrator rights.
    pub elevated: bool,
    /// The account of this process as `domain\name`.
    pub account: String,
    /// The user who is signed in to Windows, when that is another account.
    /// `None` also when Windows does not tell, for example in a service or a
    /// remote shell.
    pub signed_in: Option<String>,
}

impl RunAccount {
    /// What the user must know before saving anything, when this program does
    /// not run as the signed-in user.
    pub fn notice(&self) -> Option<String> {
        let (account, user) = (&self.account, self.signed_in.as_ref()?);
        Some(format!(
            "Wrongta runs as {account}, not as the signed-in user {user}. Settings saved here, \
             also those of a Windows queue \"for you\", belong to {account} and change nothing for \
             {user}. Install the driver here, then start Wrongta normally for your own settings."
        ))
    }
}

/// An account name in two parts, as Windows returns it.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct AccountName {
    domain: String,
    name: String,
}

#[cfg(any(windows, test))]
impl std::fmt::Display for AccountName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.domain.is_empty() {
            f.write_str(&self.name)
        } else {
            write!(f, r"{}\{}", self.domain, self.name)
        }
    }
}

/// The signed-in user `session` when it is not the account `process`.
/// `same_sid` compares the security identifiers and gives `None` when they
/// cannot be determined. Two spellings of one account are possible, so
/// different names alone do not count.
#[cfg(any(windows, test))]
fn other_user(
    process: &AccountName,
    session: &AccountName,
    same_sid: impl FnOnce() -> Option<bool>,
) -> Option<String> {
    let equal = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    if session.name.is_empty()
        || (equal(&process.name, &session.name) && equal(&process.domain, &session.domain))
    {
        return None;
    }
    (same_sid() == Some(false)).then(|| session.to_string())
}

/// The version in the answer of `wrongta-tool --version`.
#[cfg(any(windows, test))]
fn tool_version(output: &str) -> Option<&str> {
    let version = output.trim().strip_prefix("wrongta-tool ")?;
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    (version.starts_with(|c: char| c.is_ascii_digit()) && version.chars().all(plain))
        .then_some(version)
}

/// Refuse an installed tool of another version: it may not know the
/// arguments of this program. A version that cannot be read is no reason.
#[cfg(any(windows, test))]
fn check_version(installed: Option<&str>) -> Result<(), String> {
    const OWN: &str = env!("CARGO_PKG_VERSION");
    match installed {
        Some(version) if version != OWN => Err(format!(
            "The installed wrongta-tool has version {version} and this program has version {OWN}. \
             Run the installer of version {OWN} first."
        )),
        _ => Ok(()),
    }
}

/// The program is not stopped after [`WAIT`]: Windows may already be making
/// the change, and an elevated program cannot be stopped from here anyway.
#[cfg(any(windows, test))]
fn still_running(program: &str) -> String {
    format!(
        "{program} has not finished yet and may still change the queue. Read the settings again \
         before you retry"
    )
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io::Read;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, LookupAccountNameW, LookupAccountSidW, TokenElevation,
        TokenElevationType, TokenUser, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcessToken, CREATE_NO_WINDOW,
    };

    use super::{
        check_version, command_line, other_user, still_running, tool_version, AccountName,
        RunAccount, WAIT,
    };
    use crate::installed::Installed;
    use crate::spooler::{read_sized, SizedError};

    /// SHELLEXECUTEINFOW (shellapi.h). The 32-bit header packs it to 1
    /// byte, which gives the same layout there: every field is 4 bytes.
    #[repr(C)]
    struct ShellExecuteInfo {
        cb_size: u32,
        mask: u32,
        hwnd: *mut c_void,
        verb: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
        inst_app: *mut c_void,
        id_list: *mut c_void,
        class: *const u16,
        hkey_class: *mut c_void,
        hot_key: u32,
        icon_or_monitor: *mut c_void,
        process: *mut c_void,
    }

    const SEE_MASK_CLASSKEY: u32 = 0x3;
    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x40;
    const SEE_MASK_NOASYNC: u32 = 0x100;
    const SW_HIDE: i32 = 0;
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_FAILED: u32 = u32::MAX;
    const ERROR_CANCELLED: u32 = 1223;

    type ShellExecuteExW = unsafe extern "system" fn(*mut ShellExecuteInfo) -> i32;
    type WaitForSingleObject = unsafe extern "system" fn(*mut c_void, u32) -> u32;
    type GetExitCodeProcess = unsafe extern "system" fn(*mut c_void, *mut u32) -> i32;
    type CloseHandle = unsafe extern "system" fn(*mut c_void) -> i32;

    struct Api {
        shell_execute: ShellExecuteExW,
        wait: WaitForSingleObject,
        exit_code: GetExitCodeProcess,
        close: CloseHandle,
    }

    fn load(dll: &str) -> Option<*mut c_void> {
        let name: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name, System32 only, never freed.
        let module =
            unsafe { LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
        (!module.is_null()).then_some(module)
    }

    fn api() -> Result<&'static Api, String> {
        static API: OnceLock<Option<Api>> = OnceLock::new();
        API.get_or_init(|| {
            let shell = load("shell32.dll")?;
            let kernel = load("kernel32.dll")?;
            type Export = unsafe extern "system" fn() -> isize;
            // SAFETY: valid modules, NUL-terminated export names.
            let get = |m: *mut c_void, name: &std::ffi::CStr| unsafe {
                GetProcAddress(m, name.as_ptr().cast())
            };
            let f: [Export; 4] = [
                get(shell, c"ShellExecuteExW")?,
                get(kernel, c"WaitForSingleObject")?,
                get(kernel, c"GetExitCodeProcess")?,
                get(kernel, c"CloseHandle")?,
            ];
            // SAFETY: the exports have exactly these signatures
            // (shellapi.h, synchapi.h, processthreadsapi.h, handleapi.h).
            Some(unsafe {
                use std::mem::transmute as t;
                Api {
                    shell_execute: t::<Export, ShellExecuteExW>(f[0]),
                    wait: t::<Export, WaitForSingleObject>(f[1]),
                    exit_code: t::<Export, GetExitCodeProcess>(f[2]),
                    close: t::<Export, CloseHandle>(f[3]),
                }
            })
        })
        .as_ref()
        .ok_or_else(|| "shell32 or kernel32 is not available".to_string())
    }

    /// One 32-bit value about the token of this process.
    fn token_value(class: TOKEN_INFORMATION_CLASS) -> Result<i32, String> {
        let failed = || {
            format!(
                "cannot tell whether this program runs as administrator ({})",
                std::io::Error::last_os_error()
            )
        };
        let mut token: HANDLE = null_mut();
        // SAFETY: pseudo handle of this process and a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(failed());
        }
        let mut value = 0i32;
        let mut size = 0u32;
        // SAFETY: both classes used here return one 32-bit value.
        let ok = unsafe {
            GetTokenInformation(token, class, (&mut value as *mut i32).cast(), 4, &mut size)
        };
        let result = if ok == 0 { Err(failed()) } else { Ok(value) };
        // SAFETY: opened above, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(token) };
        result
    }

    /// True when this process already has administrator rights.
    pub fn is_elevated() -> Result<bool, String> {
        token_value(TokenElevation).map(|value| value != 0)
    }

    /// The `TOKEN_ELEVATION_TYPE` of this process.
    pub(crate) fn elevation_type() -> Result<i32, String> {
        token_value(TokenElevationType)
    }

    /// The TOKEN_USER of this process. The buffer also holds its SID.
    fn token_user() -> Result<Vec<u64>, String> {
        let failed = |e: std::io::Error| format!("cannot read the account of this program ({e})");
        let mut token: HANDLE = null_mut();
        // SAFETY: pseudo handle of this process and a valid out pointer.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(failed(std::io::Error::last_os_error()));
        }
        let read = read_sized(64 * 1024, |data, size, needed| {
            // SAFETY: open token; `data` is writable for `size` bytes, or
            // null with size 0 for the size query.
            if unsafe { GetTokenInformation(token, TokenUser, data.cast(), size, needed) } == 0 {
                // SAFETY: no preconditions.
                Err(unsafe { GetLastError() })
            } else {
                Ok(())
            }
        });
        // SAFETY: opened above, closed once.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(token) };
        match read {
            Ok(read) if read.size as usize >= size_of::<TOKEN_USER>() => Ok(read.buf),
            Ok(_) | Err(SizedError::TooLarge) => {
                Err(failed(std::io::ErrorKind::InvalidData.into()))
            }
            Err(SizedError::Query(code) | SizedError::Read(code)) => {
                Err(failed(std::io::Error::from_raw_os_error(code as i32)))
            }
        }
    }

    /// Text before the first NUL.
    fn text(units: &[u16]) -> String {
        let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        String::from_utf16_lossy(&units[..end])
    }

    /// Longer than any account (20 or 104 characters) or domain name (255).
    const NAME_UNITS: usize = 512;

    /// The account name of the SID in `user`, a buffer of [`token_user`].
    fn account_name(user: &[u64]) -> Result<AccountName, String> {
        let mut name = [0u16; NAME_UNITS];
        let mut domain = [0u16; NAME_UNITS];
        let (mut name_len, mut domain_len) = (NAME_UNITS as u32, NAME_UNITS as u32);
        let mut kind = 0;
        // SAFETY: `user` starts with a TOKEN_USER whose SID lies in the same
        // buffer. The outputs are writable for the given lengths.
        let ok = unsafe {
            LookupAccountSidW(
                null_mut(),
                (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            )
        };
        if ok == 0 {
            return Err(format!(
                "cannot read the account name of this program ({})",
                std::io::Error::last_os_error()
            ));
        }
        Ok(AccountName {
            domain: text(&domain),
            name: text(&name),
        })
    }

    /// The user signed in to the session of this process. The name is empty
    /// in a session without one.
    fn session_user() -> Option<AccountName> {
        type Query =
            unsafe extern "system" fn(*mut c_void, u32, i32, *mut *mut u16, *mut u32) -> i32;
        type Free = unsafe extern "system" fn(*mut c_void);
        type Export = unsafe extern "system" fn() -> isize;
        const CURRENT_SESSION: u32 = u32::MAX;
        const USER_NAME: i32 = 5;
        const DOMAIN_NAME: i32 = 7;
        let module = load("wtsapi32.dll")?;
        // SAFETY: valid module, NUL-terminated export names. The exports have
        // exactly these signatures (wtsapi32.h).
        let (query, free) = unsafe {
            (
                std::mem::transmute::<Export, Query>(GetProcAddress(
                    module,
                    c"WTSQuerySessionInformationW".as_ptr().cast(),
                )?),
                std::mem::transmute::<Export, Free>(GetProcAddress(
                    module,
                    c"WTSFreeMemory".as_ptr().cast(),
                )?),
            )
        };
        let ask = |what: i32| {
            let mut data: *mut u16 = null_mut();
            let mut bytes = 0u32;
            // SAFETY: a null server is this computer; valid out pointers.
            let ok = unsafe { query(null_mut(), CURRENT_SESSION, what, &mut data, &mut bytes) };
            if ok == 0 || data.is_null() {
                return None;
            }
            // SAFETY: the call returned `bytes` readable bytes of UTF-16.
            let answer = text(unsafe { std::slice::from_raw_parts(data, bytes as usize / 2) });
            // SAFETY: allocated by the call, freed once.
            unsafe { free(data.cast()) };
            Some(answer)
        };
        Some(AccountName {
            domain: ask(DOMAIN_NAME)?,
            name: ask(USER_NAME)?,
        })
    }

    /// Whether `account` has the SID in `user`, a buffer of [`token_user`].
    /// `None` when Windows does not find the account.
    fn has_sid(account: &AccountName, user: &[u64]) -> Option<bool> {
        let name: Vec<u16> = account.to_string().encode_utf16().chain(Some(0)).collect();
        // SECURITY_MAX_SID_SIZE is 68 bytes.
        let mut sid = [0u64; 16];
        let mut sid_len = size_of_val(&sid) as u32;
        let mut domain = [0u16; NAME_UNITS];
        let mut domain_len = NAME_UNITS as u32;
        let mut kind = 0;
        // SAFETY: NUL-terminated name, outputs writable for the given
        // lengths. After success both SIDs are valid.
        unsafe {
            let found = LookupAccountNameW(
                null_mut(),
                name.as_ptr(),
                sid.as_mut_ptr().cast(),
                &mut sid_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            );
            let own = (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            (found != 0).then(|| EqualSid(sid.as_mut_ptr().cast(), own) != 0)
        }
    }

    /// Compare the account of this process with the user signed in to its
    /// session. Reads names only; a domain account that Windows does not
    /// know from its cache can take a moment.
    pub fn run_account() -> Result<RunAccount, String> {
        let user = token_user()?;
        let account = account_name(&user)?;
        let signed_in = session_user()
            .and_then(|session| other_user(&account, &session, || has_sid(&session, &user)));
        Ok(RunAccount {
            elevated: is_elevated()?,
            account: account.to_string(),
            signed_in,
        })
    }

    struct Key(HKEY);

    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by `machine_exe_class`, closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }

    /// The machine's file type entry for programs. Only administrators can
    /// change it, unlike the merged view in HKEY_CLASSES_ROOT.
    fn machine_exe_class() -> Result<Key, String> {
        let path: Vec<u16> = r"SOFTWARE\Classes\exefile".encode_utf16().chain(Some(0)).collect();
        let mut key: HKEY = null_mut();
        // SAFETY: NUL-terminated path and a valid out pointer.
        let rc =
            unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
        if rc != 0 {
            return Err(format!(
                "cannot read how Windows starts programs as administrator (error {rc})"
            ));
        }
        Ok(Key(key))
    }

    /// Start the checked program without asking the file type settings.
    fn run_directly(program: &Path, dir: &str, args: &[&str]) -> Result<u32, String> {
        // The same argument rules as for the administrator prompt.
        command_line(args)?;
        let mut child = Command::new(program)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("cannot start {} ({e})", program.display()))?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    return status
                        .code()
                        .map(|code| code as u32)
                        .ok_or_else(|| "cannot read the exit code".into());
                }
                Ok(None) if start.elapsed() < WAIT => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => return Err(still_running(&program.display().to_string())),
                Err(e) => return Err(format!("cannot wait for {} ({e})", program.display())),
            }
        }
    }

    /// Ask the checked tool for its version, with the rights of this
    /// process. `None` when it does not answer as expected.
    fn installed_version(tool: &Installed) -> Option<String> {
        const ANSWER_WAIT: Duration = Duration::from_secs(5);
        let mut child = Command::new(&tool.exe)
            .arg("--version")
            .current_dir(&tool.dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .ok()?;
        let start = Instant::now();
        // The answer is one line, which fits the pipe without a reader.
        while child.try_wait().ok()?.is_none() {
            if start.elapsed() >= ANSWER_WAIT {
                let _ = child.kill();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut answer = String::new();
        child.stdout.take()?.take(256).read_to_string(&mut answer).ok()?;
        tool_version(&answer).map(str::to_owned)
    }

    /// Run the installed tool as administrator and return its exit code and
    /// verified path. A tool of another version is refused before the
    /// administrator prompt.
    pub fn run_elevated(args: &[&str]) -> Result<(u32, String), String> {
        let installed = crate::installed::checked_tool()?;
        let program = Path::new(&installed.exe);
        if !program.is_absolute() {
            return Err("the program path must be absolute".into());
        }
        check_version(installed_version(&installed).as_deref())?;
        if is_elevated()? {
            let code = run_directly(program, &installed.dir, args)?;
            return Ok((code, installed.exe));
        }
        let api = api()?;
        let class = machine_exe_class()?;
        let file: Vec<u16> = program.as_os_str().encode_wide().chain(Some(0)).collect();
        if file[..file.len() - 1].contains(&0) {
            return Err("the program path contains NUL".into());
        }
        let params: Vec<u16> = command_line(args)?.encode_utf16().chain(Some(0)).collect();
        let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
        let directory: Vec<u16> = installed.dir.encode_utf16().chain(Some(0)).collect();
        let mut info = ShellExecuteInfo {
            cb_size: std::mem::size_of::<ShellExecuteInfo>() as u32,
            mask: SEE_MASK_CLASSKEY | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: null_mut(),
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            parameters: params.as_ptr(),
            directory: directory.as_ptr(),
            show: SW_HIDE,
            inst_app: null_mut(),
            id_list: null_mut(),
            class: std::ptr::null(),
            hkey_class: class.0,
            hot_key: 0,
            icon_or_monitor: null_mut(),
            process: null_mut(),
        };
        // SAFETY: `info` and the strings it points at live for the call.
        if unsafe { (api.shell_execute)(&mut info) } == 0 {
            // SAFETY: no preconditions.
            let code = unsafe { GetLastError() };
            return Err(if code == ERROR_CANCELLED {
                "the administrator prompt was cancelled".into()
            } else {
                format!("cannot start {} as administrator (error {code})", program.display())
            });
        }
        if info.process.is_null() {
            return Err("the program started without a process handle".into());
        }
        let ms = u32::try_from(WAIT.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: a process handle owned by this call.
        let waited = unsafe { (api.wait)(info.process, ms) };
        // Read it before the next call replaces it.
        let wait_error = std::io::Error::last_os_error();
        let mut code = 0u32;
        // SAFETY: as above, out pointer.
        let got = unsafe { (api.exit_code)(info.process, &mut code) };
        // SAFETY: closed once.
        unsafe { (api.close)(info.process) };
        let shown = program.display().to_string();
        if waited == WAIT_FAILED {
            return Err(format!(
                "cannot wait for the program ({wait_error}). {}",
                still_running(&shown)
            ));
        }
        if waited != WAIT_OBJECT_0 {
            return Err(still_running(&shown));
        }
        if got == 0 {
            return Err("cannot read the exit code".into());
        }
        Ok((code, installed.exe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CommandLineToArgvW's rules for one argument (not the first).
    fn split(line: &str) -> Vec<String> {
        let mut args = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        let mut any = false;
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\\' {
                let mut n = 0;
                while i < chars.len() && chars[i] == '\\' {
                    n += 1;
                    i += 1;
                }
                if i < chars.len() && chars[i] == '"' {
                    cur.extend(std::iter::repeat('\\').take(n / 2));
                    if n % 2 == 1 {
                        cur.push('"');
                        i += 1;
                    }
                } else {
                    cur.extend(std::iter::repeat('\\').take(n));
                }
                any = true;
                continue;
            }
            if c == '"' {
                if in_quotes && chars.get(i + 1) == Some(&'"') {
                    cur.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = !in_quotes;
                any = true;
            } else if (c == ' ' || c == '\t') && !in_quotes {
                if any {
                    args.push(std::mem::take(&mut cur));
                    any = false;
                }
            } else {
                cur.push(c);
                any = true;
            }
            i += 1;
        }
        if any {
            args.push(cur);
        }
        args
    }

    #[test]
    fn arguments_come_back_unchanged() {
        let cases = [
            "queue-settings",
            "Rongta 80Series2 (ID-gd100000000000001)",
            "",
            "a\"b",
            "trailing\\",
            "trail space\\",
            "x\\\"y",
            "\\\\server\\q",
            "--set",
            "drawer_kick=V1",
            "a & b | c > d",
        ];
        for case in cases {
            let line = command_line(&[case, "next"]).unwrap();
            assert_eq!(split(&line), vec![case.to_string(), "next".to_string()], "{line}");
        }
        let all: Vec<&str> = cases.to_vec();
        let line = command_line(&all).unwrap();
        assert_eq!(split(&line), all.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }

    fn account(domain: &str, name: &str) -> AccountName {
        AccountName {
            domain: domain.into(),
            name: name.into(),
        }
    }

    #[test]
    fn another_account_than_the_signed_in_user_is_named() {
        let user = account("SHOP", "cashier");
        let never = || -> Option<bool> { panic!("The names were enough.") };
        assert_eq!(other_user(&account("shop", "Cashier"), &user, never), None);
        // A service or a remote shell has no signed-in user.
        assert_eq!(other_user(&account("SHOP", "admin"), &account("", ""), never), None);
        // Another spelling of the same account, and one that was not found.
        let other = account("AzureAD", "Cash.Ier");
        assert_eq!(other_user(&other, &user, || Some(true)), None);
        assert_eq!(other_user(&other, &user, || None), None);
        let found = other_user(&account("SHOP", "ADMIN_cashier"), &user, || Some(false));
        assert_eq!(found.as_deref(), Some(r"SHOP\cashier"));

        let mut run = RunAccount {
            elevated: true,
            account: r"SHOP\ADMIN_cashier".into(),
            signed_in: found,
        };
        let notice = run.notice().unwrap();
        assert!(notice.starts_with(
            r"Wrongta runs as SHOP\ADMIN_cashier, not as the signed-in user SHOP\cashier."
        ));
        run.signed_in = None;
        assert_eq!(run.notice(), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_account_of_this_process_is_read() {
        let run = run_account().unwrap();
        assert!(run.account.contains('\\'), "{run:?}");
        assert_eq!(run.elevated, is_elevated().unwrap());
    }

    #[test]
    fn a_tool_of_another_version_is_refused() {
        assert_eq!(tool_version("wrongta-tool 0.3.0\r\n"), Some("0.3.0"));
        assert_eq!(tool_version("wrongta-tool 1.0.0-rc.1\n"), Some("1.0.0-rc.1"));
        for unknown in ["", "wrongta-tool", "wrongta-tool x", "0.3.0", "wrongta-tool 1 2"] {
            assert_eq!(tool_version(unknown), None, "{unknown:?}");
        }
        assert_eq!(check_version(None), Ok(()));
        assert_eq!(check_version(Some(env!("CARGO_PKG_VERSION"))), Ok(()));
        let error = check_version(Some("0.0.1")).unwrap_err();
        assert!(error.contains("0.0.1") && error.contains("Run the installer"), "{error}");
        assert!(still_running("tool").contains("may still change the queue"));
    }

    #[test]
    fn control_characters_are_refused() {
        assert!(quote_arg("a\0b").is_err());
        assert!(quote_arg("a\nb").is_err());
        assert!(quote_arg("a\rb").is_err());
    }
}
