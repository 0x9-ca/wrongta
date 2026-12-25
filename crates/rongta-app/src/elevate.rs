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

use std::time::Duration;

/// Longest wait for the elevated program once it started.
pub const WAIT: Duration = Duration::from_secs(120);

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
pub use win::{is_elevated, run_elevated, shares_profile_with_unelevated};

/// Elevation needs Windows.
#[cfg(not(windows))]
pub fn run_elevated(_args: &[&str]) -> Result<(u32, String), String> {
    Err("running as administrator is only possible on Windows".into())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::process::{Command, Stdio};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TokenElevationType, TOKEN_INFORMATION_CLASS,
        TOKEN_QUERY,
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

    use super::{command_line, WAIT};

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

    /// True when this process has administrator rights while other programs
    /// of the same user run without them and can change the same profile.
    /// Without a split token (UAC off) they all have the same rights.
    pub fn shares_profile_with_unelevated() -> Result<bool, String> {
        elevation_type().map(super::is_split_token)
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
                Ok(None) => return Err(format!("{} did not finish in time", program.display())),
                Err(e) => return Err(format!("cannot wait for {} ({e})", program.display())),
            }
        }
    }

    /// Run the installed tool as administrator and return its exit code and verified path.
    pub fn run_elevated(args: &[&str]) -> Result<(u32, String), String> {
        let installed = crate::installed::checked_tool()?;
        let program = Path::new(&installed.exe);
        if !program.is_absolute() {
            return Err("the program path must be absolute".into());
        }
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
        let mut code = 0u32;
        // SAFETY: as above, out pointer.
        let got = unsafe { (api.exit_code)(info.process, &mut code) };
        // SAFETY: closed once.
        unsafe { (api.close)(info.process) };
        if waited != WAIT_OBJECT_0 {
            return Err(format!("{} did not finish in time", program.display()));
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

    #[test]
    fn control_characters_are_refused() {
        assert!(quote_arg("a\0b").is_err());
        assert!(quote_arg("a\nb").is_err());
        assert!(quote_arg("a\rb").is_err());
    }
}
