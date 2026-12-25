//! Options of the commands that send commands or prepared data, and the
//! options that every command that sends data has.

use clap::Args;
use rongta_escpos::{CutMode, DrawerPin};

use crate::error::{Failure, Outcome};
use crate::files;

pub(super) const NO_PRINTER: &str = "Without a printer";

/// Options of every command that sends data.
#[derive(Args, Debug, Default)]
pub(crate) struct SendOptions {
    /// Write the bytes to this file (overwritten), or to stdout for `-`,
    /// and send nothing. No printer has to be connected, and none is
    /// contacted. Give a file name in PowerShell, whose `>` and `|` change
    /// the bytes.
    #[arg(long, value_name = "FILE", help_heading = NO_PRINTER)]
    pub(crate) output: Option<String>,
    /// List the commands that would be sent, and send nothing. No printer has
    /// to be connected, and none is contacted.
    #[arg(long, help_heading = NO_PRINTER)]
    pub(crate) dry_run: bool,
}

impl SendOptions {
    /// Whether nothing may be sent.
    pub(crate) fn diverts(&self) -> bool {
        self.output.is_some() || self.dry_run
    }

    /// Refuse options that cannot work, before anything is done.
    pub(crate) fn check(&self) -> Outcome {
        let Some(file) = &self.output else {
            return Ok(());
        };
        if file == "-" && self.dry_run {
            return Err(Failure::usage(
                "--dry-run cannot be used with `--output -`: both write to stdout",
            ));
        }
        files::check_binary(file)
    }
}

#[derive(Args)]
pub(crate) struct SendArgs {
    #[command(flatten)]
    pub(crate) payload: Payload,
    /// Send commands that change the printer or act at once without
    /// asking.
    #[arg(long)]
    pub(crate) yes: bool,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

/// Raw data in one of three forms.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub(crate) struct Payload {
    /// Bytes with two hex digits each. Spaces and commas between them are
    /// ignored; "0x" is not accepted (e.g. "1b 40 0a" or "1B400A").
    #[arg(long)]
    pub(crate) hex: Option<String>,
    /// Text sent as its raw UTF-8 bytes, without code-page conversion
    /// and without a trailing line feed. `text` prints accents correctly.
    #[arg(long)]
    pub(crate) text: Option<String>,
    /// File with the bytes, such as one made with --output, or stdin for `-`.
    /// At most 16 MiB.
    #[arg(long, value_name = "FILE")]
    pub(crate) file: Option<String>,
}

#[derive(Args)]
pub(crate) struct CutArgs {
    /// Lines to feed before the cut (0-255).
    #[arg(long, default_value_t = 1)]
    pub(crate) feed: u8,
    /// Cut type.
    #[arg(long, value_enum, default_value_t = CutArg::Partial)]
    pub(crate) mode: CutArg,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub(crate) enum CutArg {
    Full,
    Partial,
}

impl From<CutArg> for CutMode {
    fn from(v: CutArg) -> Self {
        match v {
            CutArg::Full => CutMode::Full,
            CutArg::Partial => CutMode::Partial,
        }
    }
}

#[derive(Args)]
pub(crate) struct FeedArgs {
    /// Lines to feed (1-255).
    #[arg(default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..))]
    pub(crate) lines: u8,
    /// Millimetres to feed instead (1-500).
    #[arg(long, value_name = "MM", conflicts_with = "lines", value_parser = clap::value_parser!(u16).range(1..=500))]
    pub(crate) mm: Option<u16>,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

#[derive(Args)]
pub(crate) struct DrawerArgs {
    /// Connector pin of the drawer: 2 for the first one, 5 for a second one.
    #[arg(long, value_enum, default_value_t = PinArg::Two)]
    pub(crate) pin: PinArg,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub(crate) enum PinArg {
    #[value(name = "2")]
    Two,
    #[value(name = "5")]
    Five,
}

impl From<PinArg> for DrawerPin {
    fn from(pin: PinArg) -> Self {
        match pin {
            PinArg::Two => DrawerPin::Pin2,
            PinArg::Five => DrawerPin::Pin5,
        }
    }
}

#[derive(Args)]
pub(crate) struct BeepArgs {
    /// How often to beep (1-9).
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=9))]
    pub(crate) times: u8,
    /// Length of each beep (1-9). Rongta's documents disagree on the unit: 50
    /// or 100 ms.
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=9))]
    pub(crate) length: u8,
    #[command(flatten)]
    pub(crate) options: SendOptions,
}

#[derive(Args)]
pub(crate) struct QueryArgs {
    /// The question, with two hex digits for every byte, e.g. "1d 49 43".
    #[arg(long, required = true)]
    pub(crate) hex: String,
    /// Send commands that change the printer or act at once without
    /// asking.
    #[arg(long)]
    pub(crate) yes: bool,
    /// List the commands that would be sent, and send nothing. No printer has
    /// to be connected, and none is contacted.
    #[arg(long, help_heading = NO_PRINTER)]
    pub(crate) dry_run: bool,
}

/// Printer data that a command looks at and does not send.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub(crate) struct DataSource {
    /// File with the data, such as one made with --output, or stdin for `-`.
    /// At most 16 MiB.
    #[arg(value_name = "FILE")]
    pub(crate) file: Option<String>,
    /// The data itself, with two hex digits for every byte.
    #[arg(long)]
    pub(crate) hex: Option<String>,
}
