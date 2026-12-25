//! Why a command failed, and the exit status that says so.

use std::fmt;

/// Kinds of failure a script can tell apart. The kind is decided where the
/// failure happens, never from the text of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Anything without a kind of its own.
    Other,
    /// The command line asks for something that cannot be done.
    Usage,
    /// No printer is connected, or the choice does not name exactly one.
    NoPrinter,
    /// The printer was chosen but could not be used: Windows is printing,
    /// another program has it open, or it does not answer.
    NotReady,
    /// `check` could not check anything. Monitoring systems take 3 for "state
    /// unknown".
    CheckFailed,
    /// Only an administrator may do this. Nothing was changed.
    #[cfg_attr(not(windows), allow(dead_code))]
    NeedsAdmin,
}

impl Kind {
    pub(crate) const fn exit_code(self) -> u8 {
        match self {
            Kind::Other => 1,
            Kind::Usage => 2,
            Kind::NoPrinter => 3,
            Kind::NotReady => 4,
            Kind::CheckFailed => 3,
            Kind::NeedsAdmin => 5,
        }
    }

    /// Stable name in the JSON output.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Kind::Other => "error",
            Kind::Usage => "usage",
            Kind::NoPrinter => "no-such-printer",
            Kind::NotReady => "not-ready",
            Kind::CheckFailed => "check-failed",
            Kind::NeedsAdmin => "needs-administrator",
        }
    }
}

/// The exit statuses, for `--help`.
pub(crate) const EXIT_STATUS_HELP: &str = "\
Exit status:
  0  success
  1  any other error (message on stderr)
  2  usage error: nothing was done
  3  no such printer: none is connected, or --port/--id does not name exactly one
  4  the printer is busy, not ready or does not answer
  5  administrator rights are needed: nothing was changed
`check` uses the codes of monitoring systems instead (see `check --help`).";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Failure {
    pub(crate) kind: Kind,
    pub(crate) message: String,
}

pub(crate) type Outcome<T = ()> = Result<T, Failure>;

impl Failure {
    pub(crate) fn new(kind: Kind, message: impl Into<String>) -> Self {
        Failure {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn usage(message: impl Into<String>) -> Self {
        Self::new(Kind::Usage, message)
    }

    /// The same failure with a line of advice below the message.
    pub(crate) fn with_hint(mut self, hint: &str) -> Self {
        self.message.push('\n');
        self.message.push_str(hint);
        self
    }
}

/// Stop a command that only an administrator can finish before it asks
/// questions or changes something. When Windows does not say who is running
/// the program, the command goes on and Windows decides.
#[cfg(windows)]
pub(crate) fn require_admin() -> Outcome {
    if rongta_app::diagnose::elevated() == Some(false) {
        return Err(Failure::new(
            Kind::NeedsAdmin,
            "this needs administrator rights, nothing was changed. Open the terminal with \"Run as \
             administrator\" and run the command again",
        ));
    }
    Ok(())
}

/// Windows refuses some changes without administrator rights, but not for a
/// user who may manage the printer. So they are tried first, and `failure`
/// gets a hint when the program runs without these rights.
pub(crate) fn admin_hint(failure: Failure) -> Failure {
    if rongta_app::diagnose::elevated() == Some(false) {
        failure.with_hint("This may need administrator rights: run it in a terminal opened with \"Run as administrator\".")
    } else {
        failure
    }
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::new(Kind::Other, message)
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        Self::new(Kind::Other, message)
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
