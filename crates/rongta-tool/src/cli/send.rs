//! Options of the commands that send commands or prepared data, and the
//! options that every command that sends data has.

use std::net::{AddrParseError, IpAddr, SocketAddr};

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::Args;
use rongta_app::net::DEFAULT_PORT;
use rongta_app::sim::SimState;
use rongta_escpos::{CutMode, DrawerPin};

use super::PaperArg;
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

#[derive(Args)]
pub(crate) struct EmulateArgs {
    /// Address to listen on. Without a port 9100, and with port 0 a free one.
    /// With an address other than 127.0.0.1 other computers can print here
    /// too.
    #[arg(long, value_name = "ADDRESS[:PORT]", default_value = "127.0.0.1:9100", value_parser = listen_address)]
    pub(crate) listen: SocketAddr,
    /// What the printer reports when a program asks for its status.
    #[arg(
        long,
        default_value = "ok",
        value_parser = PossibleValuesParser::new(SimState::ALL.map(SimState::name))
            .try_map(|name| name.parse::<SimState>())
    )]
    pub(crate) state: SimState,
    /// Save every document in this folder, as print-0001.bin and so on.
    /// Existing files stay.
    #[arg(long, value_name = "FOLDER")]
    pub(crate) save_dir: Option<String>,
    /// Show every document as text, and draw it as a PNG picture when there is
    /// a --save-dir.
    #[arg(long)]
    pub(crate) render: bool,
    /// Width of the paper in millimetres, for --render.
    #[arg(long, value_name = "MM", value_enum, default_value_t = PaperArg::Mm80)]
    pub(crate) paper: PaperArg,
    /// End after this many documents.
    #[arg(long, value_name = "NUMBER", value_parser = clap::value_parser!(u32).range(1..))]
    pub(crate) count: Option<u32>,
}

fn listen_address(text: &str) -> Result<SocketAddr, String> {
    let bare = text.trim_start_matches('[').trim_end_matches(']');
    text.parse()
        .or_else(|_| Ok(SocketAddr::new(bare.parse::<IpAddr>()?, DEFAULT_PORT)))
        .map_err(|_: AddrParseError| "write an IP address, such as 127.0.0.1:9100".into())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_to_listen_on_can_be_left_out() {
        for (text, wanted) in [
            ("127.0.0.1", "127.0.0.1:9100"),
            ("0.0.0.0:0", "0.0.0.0:0"),
            ("::1", "[::1]:9100"),
            ("[::1]", "[::1]:9100"),
            ("[::1]:80", "[::1]:80"),
        ] {
            assert_eq!(listen_address(text).unwrap().to_string(), wanted, "{text}");
        }
        for bad in ["", "localhost", "9100", "127.0.0.1:", "127.0.0.1:70000"] {
            assert!(listen_address(bad).is_err(), "{bad}");
        }
    }
}
