//! `rongta-gui` - graphical replacement for Rongta's `PrinterTool.exe`.
//!
//! Options: `--demo` (simulated printers; settings files and the Windows
//! page still act on the real system) and `--self-check` (render every page
//! headlessly, then exit 0; a rendering failure panics and exits 101). An
//! unknown argument exits with status 1.

mod gui;
mod logo;
mod portsync;

use std::process::ExitCode;

fn main() -> ExitCode {
    // Before anything else: the GUI can run elevated to install the driver.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();

    let mut demo = false;
    let mut self_check = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--demo" => demo = true,
            "--self-check" => self_check = true,
            "-h" | "--help" => {
                println!("rongta-gui [--demo] [--self-check]");
                println!(
                    "  --demo        use simulated printers (no hardware needed); saving and \
                     the Windows page still change the real system"
                );
                println!(
                    "  --self-check  render every page and dialog headlessly once and exit \
                     (exit status 0; a rendering failure panics, exit status 101)"
                );
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::FAILURE;
            }
        }
    }
    if self_check {
        return match gui::self_check(demo) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("self-check failed: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match gui::run(demo) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
