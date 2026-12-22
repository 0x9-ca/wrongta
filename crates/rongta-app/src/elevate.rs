//! Run a program as administrator (the UAC prompt) and wait for it.
//!
//! The GUI uses this to change the queue settings for every user through
//! `wrongta-tool queue-settings ... --all-users`, which needs the Manage
//! Printers right. Only a program file next to the running program is
//! started, with arguments quoted by the rules `CommandLineToArgvW` and the
//! Rust runtime read them back with.

use std::path::{Path, PathBuf};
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

/// `name` in the folder of the running program, if that file exists. Never
/// a name with a folder part.
pub fn sibling_program(name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.contains(['\\', '/', ':'])
        || Path::new(name).file_name().and_then(|f| f.to_str()) != Some(name)
    {
        return Err(format!("{name} is not a bare file name"));
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let path = exe.with_file_name(name);
    if !path.is_file() {
        return Err(format!("{} not found", path.display()));
    }
    Ok(path)
}

#[cfg(windows)]
pub use win::run_elevated;

/// Elevation needs Windows.
#[cfg(not(windows))]
pub fn run_elevated(_program: &Path, _args: &[&str]) -> Result<u32, String> {
    Err("running as administrator is only possible on Windows".into())
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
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

    /// Start `program` with `args` as administrator (UAC prompt), hidden,
    /// wait for it and return its exit code.
    pub fn run_elevated(program: &Path, args: &[&str]) -> Result<u32, String> {
        let api = api()?;
        if !program.is_absolute() {
            return Err("the program path must be absolute".into());
        }
        let file: Vec<u16> = program.as_os_str().encode_wide().chain(Some(0)).collect();
        if file[..file.len() - 1].contains(&0) {
            return Err("the program path contains NUL".into());
        }
        let params: Vec<u16> = command_line(args)?.encode_utf16().chain(Some(0)).collect();
        let verb: Vec<u16> = "runas".encode_utf16().chain(Some(0)).collect();
        let mut info = ShellExecuteInfo {
            cb_size: std::mem::size_of::<ShellExecuteInfo>() as u32,
            mask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            hwnd: null_mut(),
            verb: verb.as_ptr(),
            file: file.as_ptr(),
            parameters: params.as_ptr(),
            directory: std::ptr::null(),
            show: SW_HIDE,
            inst_app: null_mut(),
            id_list: null_mut(),
            class: std::ptr::null(),
            hkey_class: null_mut(),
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
        Ok(code)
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
    fn control_characters_and_paths_are_refused() {
        assert!(quote_arg("a\0b").is_err());
        assert!(quote_arg("a\nb").is_err());
        assert!(quote_arg("a\rb").is_err());
        assert!(sibling_program("..\\x.exe").is_err());
        assert!(sibling_program("sub/x.exe").is_err());
        assert!(sibling_program("").is_err());
        assert!(sibling_program("no-such-program-here.exe").is_err());
    }
}
