//! Questions on the terminal.

use std::io::{self, BufRead, IsTerminal, Read, Write};

use crate::error::{Failure, Outcome};
use crate::output;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Yes,
    No,
    /// Nobody can answer: there is no terminal.
    NoTerminal,
}

/// Whether somebody can answer a question. The question goes to stdout, or
/// to stderr when stdout holds a JSON document.
pub(crate) fn interactive() -> bool {
    let shown = if output::json() {
        io::stderr().is_terminal()
    } else {
        io::stdout().is_terminal()
    };
    shown && io::stdin().is_terminal()
}

/// Print `question` and read a line. `None` when the terminal is gone or the
/// line is too long to be an answer.
fn answer_to(question: &str) -> Option<String> {
    if output::json() {
        write!(io::stderr(), "{question}").ok()?;
    } else {
        write!(io::stdout(), "{question}").ok()?;
        io::stdout().flush().ok()?;
    }
    read_line(io::stdin().lock())
}

/// Ask a yes or no question. Only a complete "y" or "yes" is a yes.
pub(crate) fn ask(question: &str) -> Answer {
    if !interactive() {
        return Answer::NoTerminal;
    }
    if answer_to(question).is_some_and(|line| is_yes(&line)) {
        Answer::Yes
    } else {
        Answer::No
    }
}

fn is_yes(line: &str) -> bool {
    let line = line.trim();
    line.eq_ignore_ascii_case("y") || line.eq_ignore_ascii_case("yes")
}

/// Ask for a step that can be left out. Without a terminal the answer is no,
/// and the output shows the question.
#[cfg(windows)]
pub(crate) fn confirm(question: &str) -> bool {
    match ask(question) {
        Answer::Yes => true,
        Answer::No => false,
        Answer::NoTerminal => {
            output::print_note(format!("{question}no (no terminal to ask on)"));
            false
        }
    }
}

/// Get the consent for a step that must not happen by accident: `yes` (the
/// option of that name) or a "yes" on the terminal. Anything else is an
/// error, so that the caller stops.
pub(crate) fn consent(question: &str, yes: bool) -> Outcome {
    if yes {
        return Ok(());
    }
    match ask(question) {
        Answer::Yes => Ok(()),
        Answer::No => Err("cancelled, nothing was done".into()),
        Answer::NoTerminal => Err(Failure::usage(
            "nothing was done: this needs a confirmation, and there is no terminal to ask on. Add \
             --yes to confirm it on the command line",
        )),
    }
}

/// Ask before something that changes the printer itself. A plain yes is
/// typed too easily, so the user has to type `name`. With `--json` there is
/// no question, because the text that belongs to it is not shown.
pub(crate) fn consent_by_name(name: &str) -> Outcome {
    if output::json() || !interactive() {
        return Err(Failure::usage(format!(
            "nothing was sent: this needs a confirmation. Add --confirm {name} to confirm it on the \
             command line, or run the command without --json in a terminal"
        )));
    }
    let typed = answer_to(&format!("Type {name} to send this, or anything else to cancel: "));
    if typed.is_some_and(|line| line.trim() == name) {
        Ok(())
    } else {
        Err("cancelled, nothing was sent".into())
    }
}

/// One line without its end. An incomplete line is no answer, and the rest of
/// an oversized one is discarded so that it cannot answer the next question.
fn read_line(mut input: impl BufRead) -> Option<String> {
    const MOST: u64 = 128;
    let mut line = Vec::new();
    (&mut input).take(MOST).read_until(b'\n', &mut line).ok()?;
    if line.pop() != Some(b'\n') {
        if line.len() as u64 + 1 == MOST {
            let _ = input.skip_until(b'\n');
        }
        return None;
    }
    String::from_utf8(line).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_requires_a_complete_affirmative_line() {
        let confirmed = |input: &[u8]| read_line(input).is_some_and(|line| is_yes(&line));
        for input in ["", "\n", "yes", "n\n", "yes please\n", "1\n", "y\0\n"] {
            assert!(!confirmed(input.as_bytes()), "{input:?}");
        }
        for input in ["y\n", " Y \r\n", "yes\n", "YES\n"] {
            assert!(confirmed(input.as_bytes()), "{input:?}");
        }
        let oversized = format!("{}yes\nno\n", " ".repeat(128));
        let mut input = oversized.as_bytes();
        assert_eq!(read_line(&mut input), None);
        assert_eq!(input, b"no\n");
    }
}
