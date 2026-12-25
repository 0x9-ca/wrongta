//! The command line of `wrongta-gui`.

use std::ffi::OsString;

/// What the program was started for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Window(Start),
    SelfCheck { demo: bool },
    Help,
    Version,
}

/// How the window starts.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// Simulated printers.
    pub demo: bool,
    /// Select this printer once the printers are known.
    pub port: Option<String>,
}

/// The text of `--help`.
pub const HELP: &str = "\
Usage: wrongta-gui [--demo] [--port NAME]
       wrongta-gui [--demo] --self-check

  --demo        use simulated printers (no hardware needed); saving and the
                Windows page still change the real system
  --port NAME   start with this printer selected. NAME is its port as
                \"wrongta-tool ports\" shows it, its Windows port such as
                USB001, or the name of its Windows printer
  --self-check  render every page and dialog headlessly once and exit
                (exit status 0; a rendering failure panics, exit status 101)
  --version     print the version and exit
  --help        print this text and exit";

/// Read the arguments, without the program's own name. An error is the line
/// to print.
///
/// They come as `OsString`s: the name of a file that was dropped on the
/// program need not be valid Unicode, and `std::env::args` panics on it.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut start = Start::default();
    let mut self_check = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--demo" => start.demo = true,
            "--self-check" => self_check = true,
            "--port" => {
                let name = args.next().map(|name| name.to_string_lossy().into_owned());
                match name {
                    Some(name) if !name.trim().is_empty() => start.port = Some(name),
                    _ => return Err("--port needs the name of a printer".into()),
                }
            }
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            option if option.starts_with('-') => {
                return Err(format!(
                    "unknown argument: {option}\nwrongta-gui --help lists the options"
                ))
            }
            // Dropped on the icon of the program, for example.
            file => {
                return Err(format!(
                    "unknown argument: {file}\nTo open a file, start the program without it and \
                     drop the file on the page that is to use it."
                ))
            }
        }
    }
    Ok(if self_check {
        Command::SelfCheck { demo: start.demo }
    } else {
        Command::Window(start)
    })
}

/// Whether somebody is waiting for a window, so that an error which nobody
/// can read may open a message box. That is the case for a plain start and
/// for files dropped on the program. A script that uses the other options
/// would wait for that box forever.
pub fn wants_window(args: &[OsString]) -> bool {
    match parse(args.iter().cloned()) {
        Ok(command) => matches!(command, Command::Window(_)),
        Err(_) => !args
            .iter()
            .any(|arg| arg.to_string_lossy().starts_with('-')),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn arguments_are_read() {
        let window = |demo, port: Option<&str>| {
            Ok(Command::Window(Start {
                demo,
                port: port.map(str::to_string),
            }))
        };
        for (list, expected) in [
            (&[][..], window(false, None)),
            (&["--demo"], window(true, None)),
            (
                &["--port", "Front counter"],
                window(false, Some("Front counter")),
            ),
            (
                &["--port", "USB001", "--demo"],
                window(true, Some("USB001")),
            ),
            (&["--self-check"], Ok(Command::SelfCheck { demo: false })),
            (
                &["--self-check", "--demo"],
                Ok(Command::SelfCheck { demo: true }),
            ),
            (&["--version"], Ok(Command::Version)),
            (&["-V"], Ok(Command::Version)),
            (&["--demo", "--help"], Ok(Command::Help)),
            (
                &["--no-such-option"],
                Err(
                    "unknown argument: --no-such-option\nwrongta-gui --help lists the options"
                        .into(),
                ),
            ),
            (
                &["--port"],
                Err("--port needs the name of a printer".into()),
            ),
            (
                &["--port", " "],
                Err("--port needs the name of a printer".into()),
            ),
        ] {
            assert_eq!(parse(args(list)), expected, "{list:?}");
        }
    }

    /// `std::env::args` panicked, with the exit status of a failed self-check.
    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_unicode_is_unknown() {
        use std::os::unix::ffi::OsStringExt;
        let name = OsString::from_vec(b"logo\xff.png".to_vec());
        let error = parse([name]).unwrap_err();
        assert!(error.starts_with("unknown argument: logo\u{fffd}.png\n"));
        assert!(error.contains("drop the file on the page"));
    }

    #[test]
    fn only_a_start_by_hand_may_open_a_message_box() {
        for list in [&[][..], &["--demo"], &["--port", "x"], &[r"C:\logo.png"]] {
            assert!(wants_window(&args(list)), "{list:?}");
        }
        for list in [
            &["--self-check"][..],
            &["--self-check", "--demo"],
            &["--help"],
            &["--version"],
            &["--no-such-option"],
            &["--no-such-option", "x"],
        ] {
            assert!(!wants_window(&args(list)), "{list:?}");
        }
    }

    #[test]
    fn help_names_every_option_and_fits_a_console() {
        for option in ["--demo", "--port", "--self-check", "--version", "--help"] {
            assert!(HELP.contains(option), "{option}");
        }
        assert!(HELP.lines().all(|line| line.len() < 80));
        // `list` shows the Windows port and the queues, but not this name.
        assert!(HELP.contains("its port as\n                \"wrongta-tool ports\" shows it"));
    }
}
