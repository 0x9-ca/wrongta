//! `gui`: start the graphical program.

use crate::error::Outcome;

/// Start the separate GUI executable.
///
/// Only a copy next to this binary or (on Windows) in the install folder is
/// started; on Windows a bare program name is never resolved through the
/// search path.
pub(crate) fn launch_gui(demo: bool) -> Outcome {
    let exe_name = if cfg!(windows) {
        "wrongta-gui.exe"
    } else {
        "wrongta-gui"
    };
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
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
    let candidate = match found {
        Some(path) => path,
        None if cfg!(windows) => {
            return Err(format!(
                "{exe_name} was not found next to wrongta-tool or in the install folder"
            )
            .into())
        }
        None => std::path::PathBuf::from(exe_name),
    };
    let mut command = std::process::Command::new(&candidate);
    if demo {
        command.arg("--demo");
    }
    command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", candidate.display()))?;
    Ok(())
}
