//! What the program prints.
//!
//! * [`out!`] prints a line of the result.
//! * [`note!`] prints a line that only confirms or explains. `--quiet` leaves
//!   it out.
//! * [`warning!`] prints `warning: ...` on stderr.
//! * [`detail!`] prints a line on stderr that belongs to an error.
//! * [`document`] sets the fields of the JSON document.
//!
//! With `--json`, stdout holds exactly one document and nothing else.
//! [`finish`] writes it, together with the notes, the warnings and the error,
//! so a command that sets no fields still has a useful one.
//!
//! No function here fails. A reader that closes the pipe early
//! (`wrongta-tool list | head -1`) or a full disk must not stop a command
//! between two steps. [`finish`] turns a failed write into an exit status.

use std::fmt;
use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::error::{Failure, Outcome};
use crate::json::{object, Json};

struct State {
    json: bool,
    quiet: bool,
    /// Lines were written with [`json_line`] in place of one document.
    streamed: bool,
    fields: Vec<(&'static str, Json)>,
    notes: Vec<String>,
    warnings: Vec<String>,
    /// The first failed write to stdout.
    failed: Option<io::Error>,
}

static STATE: Mutex<State> = Mutex::new(State {
    json: false,
    quiet: false,
    streamed: false,
    fields: Vec::new(),
    notes: Vec::new(),
    warnings: Vec::new(),
    failed: None,
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Print a line of the result.
macro_rules! out {
    ($($arg:tt)*) => { $crate::output::print_line(format_args!($($arg)*)) };
}
/// Print a line that `--quiet` leaves out.
macro_rules! note {
    ($($arg:tt)*) => { $crate::output::print_note(format!($($arg)*)) };
}
/// Print `warning: ...` on stderr.
macro_rules! warning {
    ($($arg:tt)*) => { $crate::output::print_warning(format!($($arg)*)) };
}
/// Print a line on stderr.
macro_rules! detail {
    ($($arg:tt)*) => { $crate::output::print_error_line(format_args!($($arg)*)) };
}
pub(crate) use {detail, note, out, warning};

pub(crate) fn set_up(json: bool, quiet: bool) {
    let mut state = state();
    state.json = json;
    state.quiet = quiet;
}

/// Whether the result is a JSON document.
pub(crate) fn json() -> bool {
    state().json
}

/// Add fields to the JSON document.
pub(crate) fn document(fields: Json) {
    if let Json::Object(fields) = fields {
        state().fields.extend(fields);
    }
}

pub(crate) fn print_line(text: fmt::Arguments<'_>) {
    let mut state = state();
    if !state.json {
        write_stdout(&mut state, format!("{text}\n").as_bytes());
    }
}

pub(crate) fn print_note(text: String) {
    let mut state = state();
    if state.json {
        state.notes.push(text);
    } else if !state.quiet {
        write_stdout(&mut state, format!("{text}\n").as_bytes());
    }
}

pub(crate) fn print_warning(text: String) {
    print_error_line(format_args!("warning: {text}"));
    state().warnings.push(text);
}

pub(crate) fn print_error_line(text: fmt::Arguments<'_>) {
    // Nobody can be told that stderr is gone.
    let _ = writeln!(io::stderr(), "{text}");
}

/// Write bytes that are the result as they are, such as a file for `-`.
pub(crate) fn raw(data: &[u8]) {
    write_stdout(&mut state(), data);
}

/// Print one JSON document per line, for a command that keeps running.
pub(crate) fn json_line(value: &Json) {
    let mut state = state();
    state.streamed = true;
    write_stdout(&mut state, format!("{value}\n").as_bytes());
    flush(&mut state);
}

/// False once nobody reads stdout any more, so that a command that keeps
/// running can stop.
pub(crate) fn has_reader() -> bool {
    let mut state = state();
    flush(&mut state);
    state.failed.is_none()
}

fn write_stdout(state: &mut State, data: &[u8]) {
    if state.failed.is_none() {
        state.failed = io::stdout().write_all(data).err();
    }
}

fn flush(state: &mut State) {
    if state.failed.is_none() {
        state.failed = io::stdout().flush().err();
    }
}

/// Print what is left and return the exit status.
pub(crate) fn finish(result: Outcome<u8>) -> u8 {
    let mut state = state();
    if let Err(failure) = &result {
        let _ = writeln!(io::stderr(), "error: {failure}");
    }
    if state.json && !(state.streamed && result.is_ok()) {
        let document = finished_document(&mut state, result.as_ref().err());
        write_stdout(&mut state, format!("{document}\n").as_bytes());
    }
    flush(&mut state);
    match (result, &state.failed) {
        (Err(failure), _) => failure.kind.exit_code(),
        // The reader has seen enough. That is not an error.
        (Ok(code), Some(e)) if e.kind() == io::ErrorKind::BrokenPipe => code,
        (Ok(0), Some(e)) => {
            let _ = writeln!(io::stderr(), "error: the output could not be written: {e}");
            1
        }
        (Ok(code), _) => code,
    }
}

/// Print the document for a command line that could not be used. The caller
/// has already written the message to stderr.
pub(crate) fn usage_document(failure: &Failure) {
    let mut state = state();
    let document = finished_document(&mut state, Some(failure));
    write_stdout(&mut state, format!("{document}\n").as_bytes());
    flush(&mut state);
}

fn finished_document(state: &mut State, failure: Option<&Failure>) -> Json {
    let mut fields = vec![
        // Raised when a field changes its meaning or goes away.
        ("schema", Json::from(1u8)),
        ("version", Json::from(env!("CARGO_PKG_VERSION"))),
        ("ok", Json::from(failure.is_none())),
    ];
    fields.append(&mut state.fields);
    fields.push(("notes", std::mem::take(&mut state.notes).into()));
    fields.push(("warnings", std::mem::take(&mut state.warnings).into()));
    fields.push((
        "error",
        failure.map_or(Json::Null, |failure| {
            object! {
                "kind" => failure.kind.name(),
                "exit_status" => failure.kind.exit_code(),
                "message" => &failure.message,
            }
        }),
    ));
    Json::Object(fields)
}
