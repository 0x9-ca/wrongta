//! `wrongta-gui` - graphical replacement for Rongta's `PrinterTool.exe`.
//!
//! The options are in [`options::HELP`]. `--demo` uses simulated printers;
//! settings files and the Windows page still act on the real system.
//! `--self-check` renders every page headlessly and exits with status 0; a
//! rendering failure panics and exits with status 101. A wrong argument and a
//! window that cannot open exit with status 1.
//!
//! On Windows this is a GUI program (PE subsystem 2): Windows opens no
//! console window for it. When it is started from a console with an
//! argument (`--help`, `--self-check`, a wrong argument), it attaches to that
//! console so its lines are printed there. A plain start never attaches, so
//! closing the terminal it came from does not close the app. An error that
//! nobody could read that way opens a message box.

// Not under `cargo test`: the test harness prints its results.
#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

mod console;
mod gui;
mod known_folder;
mod options;
mod pages;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::ExitCode;

use options::{Command, Start};

fn main() -> ExitCode {
    // Before anything else: the GUI can run elevated to install the driver.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let by_hand = options::wants_window(&args);
    #[cfg(windows)]
    if let Err(e) = rongta_driver::refuse_wow64() {
        return fail(&format!("error: {e}"), by_hand);
    }

    if !args.is_empty() {
        console::attach_parent();
    }
    match options::parse(args) {
        Ok(Command::Help) => println!("{}", options::HELP),
        Ok(Command::Version) => println!("wrongta-gui {}", env!("CARGO_PKG_VERSION")),
        Ok(Command::SelfCheck { demo }) => {
            if let Err(e) = gui::self_check(demo) {
                return fail(&format!("self-check failed: {e}"), false);
            }
        }
        Ok(Command::Window(start)) => {
            if let Err(e) = open_window(start) {
                return fail(&format!("error: {e}"), by_hand);
            }
        }
        Err(e) => return fail(&e, by_hand),
    }
    ExitCode::SUCCESS
}

/// Print why the program ends, or show it in a message box when `by_hand`
/// allows that and nobody could read the printed line.
fn fail(text: &str, by_hand: bool) -> ExitCode {
    let visible = console::attach_parent();
    eprintln!("{text}");
    if by_hand && !visible {
        console::message_box(gui::APP_TITLE, text);
    }
    ExitCode::FAILURE
}

/// Run the window until it is closed. Without OpenGL 2.0 the libraries below
/// it return an error or panic, depending on what is missing.
fn open_window(start: Start) -> Result<(), String> {
    let result = catch_unwind(AssertUnwindSafe(|| gui::run(start)))
        .unwrap_or_else(|panic| Err(gui::panic_message(panic)));
    result.map_err(|e| {
        if gui::was_shown() {
            format!(
                "{} had to stop: {e}\n\nChanges that were not saved are lost. Start the program \
                 again.",
                gui::APP_TITLE
            )
        } else {
            format!(
                "{} cannot open its window: {e}\n\nIt needs OpenGL 2.0 or newer. Install the \
                 graphics driver from the maker of this PC. On a PC with an ARM processor also \
                 install the OpenCL and OpenGL Compatibility Pack from the Microsoft Store. In a \
                 remote or virtual desktop, start the program on the PC itself.\n\nThe command \
                 line program wrongta-tool works without OpenGL.",
                gui::APP_TITLE
            )
        }
    })
}
