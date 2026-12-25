//! `wrongta-tool` - command-line replacement for Rongta's `PrinterTool`.
//!
//! The original GUI app (PrinterTool.exe + ToolUseDll.dll) combined USB/COM/
//! LPT/network device access with ESC/POS configuration dialogs and logo or
//! firmware downloads. This tool keeps the USB device, the plain network
//! connection and the protocol core as scriptable subcommands. COM and LPT
//! printers, firmware download and page mode were not carried over.
//!
//! Exit status: see [`error::EXIT_STATUS_HELP`]. Errors are `error: ...` on
//! stderr, and results are on stdout.
//!
//! Examples:
//!
//! ```text
//! wrongta-tool list
//! wrongta-tool info --port "RongtaUSB PORT:SN-ABC123"
//! wrongta-tool status --port "RongtaUSB PORT:SN-ABC123"
//! wrongta-tool test --id serial:ABC123
//! wrongta-tool send --hex "1b 40 48 65 6c 6c 6f 0a"
//! wrongta-tool qr url https://example.com --preview code.png
//! wrongta-tool check --format prometheus --output printer.prom
//! ```
//!
//! [`UsbBackend`] holds the device lock to coordinate access among Wrongta
//! programs. Windows printing does not take the lock, so the backend checks
//! each local queue on the port once. A printing flag, an unknown
//! status flag or any other active state blocks direct access.
//! Otherwise, finished jobs, paused jobs and jobs in paused queues allow
//! access.
//! If the printer option "Hold mismatched documents" is on, Windows holds
//! a job whose settings do not match the printer. A held job alone allows
//! a status query, as does a job stopped by a printer fault. A spooling
//! or restarting job counts as stopped if Windows reports a fault for it.
//! Windows can skip a held job and start the next one. A waiting job
//! (status exactly `0`) blocks the query even behind a held job unless a
//! printer fault has stopped an earlier job that Windows does not hold.
//! In a queue with one port, this exception lets users check whether the
//! printer has run out of paper while later jobs wait. In a queue with
//! several ports, any waiting job blocks the query because Windows can
//! send it to this port. Any held, stopped, waiting or active job blocks
//! all other commands. If a queue blocks access and Windows is not
//! printing normally there, the message lists each cause Windows reports
//! for the stopped job. For a queue with several ports, the message names
//! the queue because the stopped job can belong to another port.
//! A job that starts after the check can still interleave with commands.
//! The backend verifies the device identity after opening the printer and
//! uses `--timeout` for the lock wait and I/O.

mod ask;
mod cli;
mod commands;
mod delivery;
mod drawing;
mod error;
mod files;
mod json;
mod listing;
mod output;
mod queues;
mod safety;
mod select;
mod target;
mod values;

use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches};

use cli::Cli;
use error::{Failure, Kind};

fn main() -> ExitCode {
    // Before anything else: `install` runs elevated.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();
    #[cfg(windows)]
    if let Err(e) = rongta_driver::refuse_wow64() {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let parsed = Cli::command()
        .try_get_matches()
        .and_then(|matches| Ok((Cli::from_arg_matches(&matches)?, cli::command_name(&matches))));
    let (cli, name) = match parsed {
        Ok(parsed) => parsed,
        Err(e) => return refused_command_line(&e),
    };
    output::set_up(cli.wants_json(), cli.quiet);
    ExitCode::from(output::finish(commands::run(&cli, &name)))
}

/// `--help`, `--version` or a command line that clap does not understand.
fn refused_command_line(e: &clap::Error) -> ExitCode {
    // clap writes help to stdout and errors to stderr. It ignores a closed
    // pipe.
    let _ = e.print();
    if !e.use_stderr() {
        return ExitCode::SUCCESS;
    }
    let kind = if cli::is_check(std::env::args_os()) {
        Kind::CheckFailed
    } else {
        Kind::Usage
    };
    // The rest of the line may be unusable, but a script that asked for JSON
    // still gets a document.
    if std::env::args_os().any(|arg| arg == "--json") {
        output::set_up(true, false);
        output::usage_document(&Failure::new(kind, e.to_string()));
    }
    ExitCode::from(kind.exit_code())
}
