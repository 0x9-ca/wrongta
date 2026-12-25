//! Questions on the terminal.

#[cfg(windows)]
pub(crate) fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

#[cfg(any(windows, test))]
pub(crate) fn read_confirmation(mut input: impl std::io::BufRead) -> bool {
    use std::io::{BufRead, Read};
    let mut line = Vec::new();
    if (&mut input).take(128).read_until(b'\n', &mut line).is_err() {
        return false;
    }
    if !line.ends_with(b"\n") {
        // Discard the rest of an oversized answer so it cannot approve the next prompt.
        if line.len() == 128 {
            let _ = input.skip_until(b'\n');
        }
        return false;
    }
    let answer = line.trim_ascii();
    answer.eq_ignore_ascii_case(b"y") || answer.eq_ignore_ascii_case(b"yes")
}

#[cfg(windows)]
pub(crate) fn confirm(question: &str) -> bool {
    use std::io::Write;
    if !interactive() {
        println!("{question}no (no terminal to ask on)");
        return false;
    }
    let mut output = std::io::stdout().lock();
    write!(output, "{question}").is_ok()
        && output.flush().is_ok()
        && read_confirmation(std::io::stdin().lock())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_requires_a_complete_affirmative_line() {
        for input in ["", "\n", "yes", "n\n", "yes please\n", "1\n", "y\0\n"] {
            assert!(!read_confirmation(input.as_bytes()));
        }
        let oversized = format!("{}yes\nno\n", " ".repeat(128));
        let mut input = oversized.as_bytes();
        assert!(!read_confirmation(&mut input));
        assert_eq!(input, b"no\n");
        for input in ["y\n", " Y \r\n", "yes\n", "YES\n"] {
            assert!(read_confirmation(input.as_bytes()));
        }
    }
}
