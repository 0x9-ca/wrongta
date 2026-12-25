//! `gui`: start the graphical program.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use rongta_app::sim::demo_printers;

use crate::error::Outcome;
use crate::select::select_index;
use crate::target::Target;

/// Start the separate GUI executable, with the chosen printer selected.
///
/// Only a copy next to this binary or (on Windows) in the install folder is
/// started; on Windows a bare program name is never resolved through the
/// search path.
pub(crate) fn launch(target: &Target, demo: bool) -> Outcome {
    let mut arguments = Vec::new();
    if demo {
        arguments.push("--demo".to_string());
    }
    if target.selector().is_explicit() {
        // Checked here, because the messages of the GUI are not visible.
        let port = if demo {
            let printers = demo_printers();
            let index = select_index(&printers, target.selector())?;
            printers[index].port_name.clone()
        } else {
            target.printer()?.port_name
        };
        arguments.extend(["--port".to_string(), port]);
    }
    start(&find_program()?, &arguments)
}

fn find_program() -> Outcome<PathBuf> {
    let exe_name = if cfg!(windows) {
        "wrongta-gui.exe"
    } else {
        "wrongta-gui"
    };
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        dirs.push(dir);
    }
    #[cfg(windows)]
    if let Ok(dir) = rongta_driver::install::install_dir() {
        dirs.push(dir);
    }
    let found = dirs
        .iter()
        .map(|dir| dir.join(exe_name))
        .find(|path| path.is_file());
    match found {
        Some(path) => Ok(path),
        None if cfg!(windows) => Err(format!(
            "{exe_name} was not found next to wrongta-tool or in the install folder"
        )
        .into()),
        None => Ok(PathBuf::from(exe_name)),
    }
}

/// Start `program` on its own: it gets none of the pipes of this program, or
/// a script that reads them would wait until the window is closed.
fn start(program: &Path, arguments: &[String]) -> Outcome {
    #[cfg(windows)]
    keep_standard_handles();
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", program.display()))?;
    // Its messages cannot be seen, so report at least that it did not stay.
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(50));
        if let Ok(Some(status)) = child.try_wait() {
            if !status.success() {
                return Err(format!(
                    "{} ended right after its start ({status})",
                    program.display()
                )
                .into());
            }
            break;
        }
    }
    Ok(())
}

/// Do not let a child process inherit the standard handles of this one. The
/// standard library hands every inheritable handle to a child, also when the
/// child has other standard handles.
#[cfg(windows)]
fn keep_standard_handles() {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        SetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };

    for handle in [
        std::io::stdin().as_raw_handle(),
        std::io::stdout().as_raw_handle(),
        std::io::stderr().as_raw_handle(),
    ] {
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            // SAFETY: A standard handle of this process, which stays open.
            // Without success the caller's pipe only stays open longer.
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_program_that_ends_at_once_is_reported_and_no_other_is_waited_for() {
        let run = |script: &str| start(Path::new("/bin/sh"), &["-c".into(), script.into()]);
        assert_eq!(run("exit 0"), Ok(()));
        assert!(run("exit 3")
            .unwrap_err()
            .message
            .contains("ended right after"));
        let started = Instant::now();
        assert_eq!(run("sleep 5"), Ok(()));
        assert!(started.elapsed() < Duration::from_secs(4));
        assert!(start(Path::new("/nonexistent"), &[]).is_err());
    }
}
