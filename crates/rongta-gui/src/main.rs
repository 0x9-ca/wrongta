//! `wrongta-gui` - graphical replacement for Rongta's `PrinterTool.exe`.
//!
//! Options: `--demo` (simulated printers; settings files and the Windows
//! page still act on the real system) and `--self-check` (render every page
//! headlessly, then exit 0; a rendering failure panics and exits 101). An
//! unknown argument exits with status 1.
//!
//! On Windows this is a GUI program (PE subsystem 2): Windows opens no
//! console window for it. When it is started from a console with an
//! argument (`--help`, `--self-check`, a wrong argument), it attaches to that
//! console so its lines are printed there. A plain start never attaches, so
//! closing the terminal it came from does not close the app.

// Not under `cargo test`: the test harness prints its results.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod console;
mod gui;
mod known_folder;
mod pages;

use std::process::ExitCode;

fn main() -> ExitCode {
    // Before anything else: the GUI can run elevated to install the driver.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();
    #[cfg(windows)]
    if let Err(e) = rongta_driver::refuse_wow64() {
        console::attach_parent();
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        console::attach_parent();
    }
    let mut demo = false;
    let mut self_check = false;
    for arg in args {
        match arg.as_str() {
            "--demo" => demo = true,
            "--self-check" => self_check = true,
            "-h" | "--help" => {
                println!("wrongta-gui [--demo] [--self-check]");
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
            console::attach_parent();
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
