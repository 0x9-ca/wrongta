//! `rongta-gui` - graphical replacement for Rongta's `PrinterTool.exe`.

mod gui;

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut demo = false;
    let mut self_check = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--demo" => demo = true,
            "--self-check" => self_check = true,
            "-h" | "--help" => {
                println!("rongta-gui [--demo] [--self-check]");
                println!("  --demo        use simulated printers (no hardware needed)");
                println!("  --self-check  render one UI frame headlessly and exit");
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
