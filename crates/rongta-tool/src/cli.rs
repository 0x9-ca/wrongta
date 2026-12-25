//! The command line: every command, option and help text.
//!
//! A subcommand's argument must not have the name of a global option. clap
//! would store both under one id (there is a test for that).

mod logos;
mod print;
mod queues;
mod send;
mod settings;

pub(crate) use logos::*;
pub(crate) use print::*;
pub(crate) use queues::*;
pub(crate) use send::*;
pub(crate) use settings::*;

use std::time::Duration;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{ArgMatches, Args, Parser, Subcommand};
use rongta_app::net::NetAddress;
use rongta_app::sim::SimState;

use crate::error::EXIT_STATUS_HELP;
use crate::target::Accepts;

/// Largest accepted `--timeout` (one hour), in milliseconds.
pub(crate) const MAX_TIMEOUT_MS: u64 = 3_600_000;

const TARGET: &str = "Which printer (a command refuses the options that it cannot use)";
const OUTPUT: &str = "Output and time limits";

const AFTER_HELP: &str = concat!(
    "\
Which printer: without --port, --id or another choice, the only connected printer is used. With \
several printers a command that needs one stops and lists them. A command that cannot use one of \
these options refuses it and does nothing.\n\n",
    "\
--timeout is used by the commands that talk to the printer. The others ignore it."
);

#[derive(Parser)]
#[command(
    name = "wrongta-tool",
    version,
    about = "Wrongta Printer Tool: configure and test Rongta receipt printers",
    after_help = format!("{AFTER_HELP}\n\n{EXIT_STATUS_HELP}"),
)]
pub(crate) struct Cli {
    /// The printer with this port name, exactly as `ports` lists it, e.g.
    /// "RongtaUSB PORT:SN-ABC123". Not the Windows port (USB001).
    #[arg(long, global = true, value_name = "NAME", conflicts_with = "id", help_heading = TARGET)]
    pub(crate) port: Option<String>,
    /// The printer with this identity, as `list` shows it, e.g.
    /// "serial:ABC123" or "instance:5&1&0". Port tokens such as "SN-ABC123"
    /// or "ID-5&1&0" work as well. Letter case matters. Quote values with
    /// `&`.
    #[arg(long, global = true, value_name = "IDENTITY", help_heading = TARGET)]
    pub(crate) id: Option<String>,
    /// A printer on the network: IP address or host name, port 9100 unless
    /// given. Not tested with an RP332. Print jobs of other programs are not
    /// noticed.
    #[arg(long, global = true, value_name = "ADDRESS[:PORT]", help_heading = TARGET)]
    pub(crate) host: Option<NetAddress>,
    /// Print through this Windows print queue, as `queues` lists it, instead of
    /// sending directly to the printer. Windows then prints one document after
    /// the other. Only for commands that send data: nothing can be read from
    /// the printer this way.
    // The positional QUEUE of other commands has the name `queue`.
    #[arg(
        long = "queue",
        id = "target_queue",
        global = true,
        value_name = "NAME",
        help_heading = TARGET
    )]
    pub(crate) queue: Option<String>,
    /// Use one made-up printer in this state instead of a real one, to try
    /// commands and scripts. Nothing is sent. Its identity is
    /// "serial:DEMO0001", and `settings` keeps a real settings file for it.
    #[arg(
        long,
        global = true,
        value_name = "STATE",
        help_heading = TARGET,
        value_parser = PossibleValuesParser::new(SimState::ALL.map(SimState::name))
            .try_map(|name| name.parse::<SimState>())
    )]
    pub(crate) simulate: Option<SimState>,
    /// Print one JSON document on stdout instead of text. It always has the
    /// fields "ok", "notes", "warnings" and "error". Non-ASCII letters are
    /// escaped, so every shell reads it correctly. `emulate` and `check
    /// --watch` keep running and print a shorter document per line.
    #[arg(long, global = true, help_heading = OUTPUT)]
    pub(crate) json: bool,
    /// Leave out messages that only confirm what was done. Results, warnings
    /// and errors are still printed.
    #[arg(long, short, global = true, help_heading = OUTPUT)]
    pub(crate) quiet: bool,
    /// Longest wait for the printer in milliseconds (1 to 3600000): until
    /// another program lets go of it, for one answer, and for one write.
    /// Large data gets one second more for every 16 KiB. `status` asks up to
    /// four questions but gives up at the first one without an answer.
    #[arg(
        long,
        global = true,
        value_name = "MS",
        help_heading = OUTPUT,
        default_value_t = 3000,
        value_parser = clap::value_parser!(u64).range(1..=MAX_TIMEOUT_MS)
    )]
    timeout: u64,
    #[command(subcommand)]
    pub(crate) command: Command,
}

impl Cli {
    /// Whether stdout is for JSON only.
    pub(crate) fn wants_json(&self) -> bool {
        let check = |args: &CheckArgs| args.format == Some(CheckFormat::Json);
        self.json || matches!(&self.command, Command::Check(args) if check(args))
    }

    pub(crate) fn timeout(&self) -> Duration {
        // The parser bounds the value to 1..=MAX_TIMEOUT_MS; rongta-usb
        // additionally saturates the conversion to Win32 milliseconds.
        Duration::from_millis(self.timeout.clamp(1, MAX_TIMEOUT_MS))
    }
}

/// The command in `matches` as the user typed it, e.g. `settings set`.
pub(crate) fn command_name(matches: &ArgMatches) -> String {
    let mut words = Vec::new();
    let mut next = matches.subcommand();
    while let Some((name, matches)) = next {
        words.push(name);
        next = matches.subcommand();
    }
    words.join(" ")
}

/// Whether an unusable command line was meant for `check`, whose exit
/// statuses have a meaning of their own.
pub(crate) fn is_check(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    <Cli as clap::CommandFactory>::command()
        .ignore_errors(true)
        .try_get_matches_from(arguments)
        .is_ok_and(|matches| matches.subcommand_name() == Some("check"))
}

/// Whether an unusable command line asked for JSON: with `--json`, or with
/// `check --format json`.
pub(crate) fn asks_for_json(arguments: impl IntoIterator<Item = std::ffi::OsString>) -> bool {
    // What follows `--` is a value, whatever it looks like.
    let arguments: Vec<_> = arguments.into_iter().take_while(|arg| arg != "--").collect();
    let format = |pair: &[std::ffi::OsString]| pair[0] == "--format" && pair[1] == "json";
    arguments
        .iter()
        .any(|arg| arg == "--json" || arg == "--format=json")
        || arguments.windows(2).any(format)
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List connected printers with their stable identities.
    List,
    /// Show detailed information for one printer.
    Info,
    /// Query printer status (DLE EOT 1-4).
    ///
    /// The exit status is 0 when all four registers answer, also when the
    /// printer reports a problem such as missing paper.
    Status,
    /// Print receipts, vouchers or labels from a template and a file with
    /// values.
    ///
    /// A template is a text file in which `{name}` stands for a value and
    /// lines such as `@bold`, `@row`, `@qr` and `@cut` format it. `examples`
    /// writes some to a folder, with explanations. Pictures are only taken
    /// from the folder of the template and the folders in it. With several
    /// receipts, all are checked before the first is printed.
    Print(PrintArgs),
    /// Write example templates for `print` to a folder.
    Examples {
        /// Folder for the files. It has to be new or empty.
        folder: String,
    },
    /// Print text.
    ///
    /// Every argument is a line: `text "Table 4" "2 x Espresso"`. Code pages,
    /// styles and sizes have not been tested on the RP332.
    Text(TextArgs),
    /// Print a barcode. Not tested on the RP332.
    ///
    /// A code that is wider than the paper would not print at all, so that is
    /// an error, which names the largest width that fits.
    Barcode(BarcodeArgs),
    /// Print a QR code: text, a web page, Wi-Fi, a phone number and more. Not
    /// tested on the RP332.
    ///
    /// A code that is wider than the paper would not print at all, so that is
    /// an error, which names the largest size that fits.
    Qr(QrArgs),
    /// Print a PDF417 code. Not tested on the RP332.
    ///
    /// Rongta's documents for this printer do not name the command. It is the
    /// common one of ESC/POS printers, and a printer without it prints
    /// nothing or some of the data as text. Try it with --cut none first.
    Pdf417(Pdf417Args),
    /// Print a picture: PNG, JPEG or BMP.
    ///
    /// The printer only has black dots. For photos try `--dither
    /// floyd-steinberg` and look at the result with --preview.
    Image(ImageArgs),
    /// Print a short ESC/POS test receipt and cut (not the printer's
    /// built-in self test, which only the GUI sends), or a test sheet.
    Test(TestArgs),
    /// Print the name of a printer in large letters, to find out which of
    /// several printers it is.
    NameSlip(NameSlipArgs),
    /// The logos in the memory of the printer: print, upload, export, clear.
    ///
    /// A stored logo prints fast, and templates print it with `@logo 1`. The
    /// printer cannot list its logos, so copies of the last upload are kept on
    /// this PC.
    Logos {
        #[command(subcommand)]
        action: LogosAction,
    },
    /// Initialize the printer (ESC @).
    Init(SendOptions),
    /// Feed paper and cut.
    Cut(CutArgs),
    /// Feed paper.
    Feed(FeedArgs),
    /// Open the cash drawer.
    ///
    /// Sends the same pulse of 50 ms as the cash drawer setting of the Windows
    /// driver. Not tested on the RP332.
    Drawer(DrawerArgs),
    /// Beep. Not tested on the RP332.
    Beep(BeepArgs),
    /// Send raw bytes: hex ("1b 40 0a"), text or a file.
    ///
    /// The data is checked first. A command that is forbidden or incomplete
    /// is refused. Commands that change the printer's settings or memory or
    /// act at once need --yes or a yes on the terminal. `decode` shows what a
    /// file does.
    Send(SendArgs),
    /// Send bytes and show the printer's answer.
    ///
    /// "1d 49 43" asks for the name of the model. The answer is printed as hex
    /// and as text. Without an answer within --timeout the exit status is 4.
    /// A printer can print a question that it does not know as text.
    Query(QueryArgs),
    /// List the commands in printer data: a file, stdin or hex. Nothing is
    /// sent.
    ///
    /// Every line has the position, the bytes as printer manuals write them,
    /// and the meaning. Warnings name what `send` would ask about or refuse.
    /// The passwords in Wi-Fi codes are shown.
    Decode(DataSource),
    /// Draw printer data as a picture or as text. Nothing is sent.
    ///
    /// The letters look different on real paper. Warnings name what a printer
    /// does that the drawing does not show.
    Render(RenderArgs),
    /// Be a network printer: receive what other programs print, and save or
    /// show it instead of printing.
    ///
    /// Every connection is one document. Programs that only ask for the status
    /// get an answer and make no document. With --json every event is a
    /// document on a line of its own. Stop it with Ctrl+C.
    ///
    /// It is made for trying programs without paper. It does not copy the
    /// behavior of an RP332.
    ///
    /// Try it with a second terminal: `wrongta-tool test --host 127.0.0.1`.
    Emulate(EmulateArgs),
    /// Show the printer's manufacturer, model and serial (parsed from its
    /// IEEE-1284 ID), VID/PID, device path and port.
    Id,
    /// Manage the port monitor registration (Windows, administrator).
    Monitor {
        #[command(subcommand)]
        action: MonitorAction,
    },
    /// List the connected printers by port name (the `--port` selector)
    /// with the USB port Windows gave each one and the Rongta queues that
    /// print to it.
    Ports {
        #[command(subcommand)]
        action: Option<PortsAction>,
    },
    /// Launch the graphical version of the tool.
    ///
    /// This is wrongta-gui next to this program, else in
    /// %ProgramFiles%\Wrongta. The command ends once it has started. With
    /// --port or --id it starts with that printer selected.
    Gui {
        /// Use simulated printers (no hardware needed). Saved settings and
        /// the Windows page still act on the real system.
        #[arg(long)]
        demo: bool,
    },
    /// Install the program files, the driver and a print queue for every
    /// connected printer (Windows, run as administrator).
    ///
    /// The program files go to %ProgramFiles%\Wrongta. Every connected RP332
    /// gets one queue on the USB port Windows gave it (USB001, ...). No port
    /// monitor is installed.
    ///
    /// This asks only before it sets IgnoreHWSerNum, moves an existing queue
    /// or prints a receipt. Everything else is done without a question. With
    /// no printer connected it adds the drivers and says so.
    ///
    /// The exit status is 0 only when every connected and supported printer
    /// could be set up.
    Install(InstallArgs),
    /// Print a "which printer is this?" receipt through a queue, after
    /// asking (Windows).
    Identify {
        #[command(flatten)]
        choice: QueueChoice,
        /// Print without asking first.
        #[arg(long)]
        yes: bool,
    },
    /// Show or remove Windows' IgnoreHWSerNum flag for the RP332 models
    /// (Windows, remove needs administrator rights).
    ///
    /// It is read from the registry, so no printer has to be connected.
    SerialFlag {
        #[command(subcommand)]
        action: SerialFlagAction,
    },
    /// Show or change the extra USB IDs an administrator allowed (Windows;
    /// add and remove need administrator rights).
    ///
    /// Rongta's own ID 0FE6:811E needs no entry.
    UsbIds {
        #[command(subcommand)]
        action: Option<UsbIdsAction>,
    },
    /// Remove all print queues that use a Rongta driver, after asking
    /// (Windows, run as administrator).
    ///
    /// It always removes the queues of every Rongta printer of this PC.
    /// Drivers, program files and saved settings stay.
    Uninstall {
        /// Also remove the port monitor registration and System32\rongta_mon.dll.
        #[arg(long)]
        monitor: bool,
        /// Remove them without asking first.
        #[arg(long)]
        yes: bool,
    },
    /// List the installed Rongta print queues (Windows).
    Queues,
    /// Show or change the Windows settings of Rongta print queues.
    ///
    /// These are the 9 print ticket settings (cut, feed, buzzer, code page,
    /// font, Chinese mode, left margin, alignment, inverse), which the queue
    /// alone keeps, and its 2 printer properties (cash drawer, panel
    /// buttons). The printer properties belong to the queue for every user:
    /// changing them needs --all-users and an elevated run.
    ///
    /// With several queues, every one is tried. The exit status is 0 only if
    /// all of them took all settings.
    QueueSettings(QueueSettingsArgs),
    /// Show, change and send the saved settings of a printer.
    ///
    /// Every printer has its own settings file. Without a printer the default
    /// profile is used, which also serves printers without a file of their
    /// own. The settings that the Windows queue keeps are not in it: see
    /// `queue-settings`.
    ///
    /// Run commands that save settings of the same printer one after the
    /// other, not at the same moment.
    Settings(SettingsArgs),
    /// Save the setup of a printer in one file: its saved settings and those
    /// of its Windows print queue.
    ///
    /// Not in the file: paper size, sharing and permissions of the queue,
    /// logos stored in the printer, and whatever else the printer itself
    /// remembers. `settings validate` checks a file.
    Backup(BackupArgs),
    /// Restore the setup of a printer from a file, after showing the changes
    /// and asking.
    ///
    /// The file may come from another printer, for example one that broke.
    /// The printer itself is not changed: `settings send-group` writes the
    /// values that it keeps, and the command lists the groups to send.
    ///
    /// The exit status is 0 only if everything in the file was restored.
    Restore(RestoreArgs),
    /// Show the documents in the Rongta print queues, or cancel, pause,
    /// resume or restart one of them (Windows).
    Jobs {
        #[command(subcommand)]
        action: Option<JobsAction>,
    },
    /// Check the printers for a monitoring system.
    ///
    /// Without --port, --id or --host it checks every connected printer:
    /// whether it is there, whether the Print Spooler runs, and whether
    /// documents are stuck in its queues. It changes nothing.
    ///
    /// The exit status is the one monitoring systems expect:
    /// 0 OK, 1 warning, 2 critical, 3 unknown. Every failure of the check
    /// itself is 3, also a wrong option.
    Check(CheckArgs),
    /// Find out why a printer does not print, and what to do about it.
    ///
    /// Reads the state of Windows and asks the printer for its status, but
    /// never while Windows is printing. It changes nothing. The exit status
    /// is 0 also when it finds a problem; scripts use `check`.
    Doctor,
    /// Write a report for a support request.
    ///
    /// It has the state of the printers, queues and drivers. Serial numbers
    /// are shortened, and Wi-Fi data, print data and the names of documents
    /// and users are left out. It is sent nowhere. Please read it before you
    /// share it.
    SupportReport {
        /// File to write (overwritten). Without it the report is printed.
        #[arg(long, value_name = "FILE")]
        output: Option<String>,
    },
    /// Print a script that completes commands and options in a shell.
    ///
    /// PowerShell: add `wrongta-tool completions powershell | Out-String |
    /// Invoke-Expression` to the file that $PROFILE names. bash: write the
    /// output to a file and load it from .bashrc.
    Completions {
        /// The shell.
        shell: clap_complete::Shell,
    },
    /// Show the installed Rongta Receipt drivers, and the driver data this
    /// version generates.
    #[command(alias = "drivers")]
    Driver {
        #[command(subcommand)]
        action: DriverAction,
    },
}

#[derive(Args)]
pub(crate) struct InstallArgs {
    /// Also handle printers with this USB ID (VID:PID, for example
    /// 0FE6:8800; repeatable). Only Rongta's own ID 0FE6:811E is handled
    /// without this. The ID must be one of the driver's known receipt
    /// printer IDs and stays allowed for later runs (see usb-ids).
    #[arg(long = "include-id", value_name = "VID:PID", value_parser = parse_include_id)]
    pub(crate) include_id: Vec<(u16, u16)>,
    /// Never ask, also in a terminal. Every question counts as answered with
    /// no.
    #[arg(long)]
    pub(crate) non_interactive: bool,
    /// Fail when fewer than this many printers have a queue at the end. What
    /// could be installed stays, so the command can be run again later.
    #[arg(long, value_name = "N", value_parser = parse_count)]
    pub(crate) expect_printers: Option<usize>,
    /// Also register the OEM UI plug-in (wrongta_ui.dll) with the driver
    /// (diagnostics; hidden; off by default).
    #[arg(long = "ui-plugin", hide = true)]
    pub(crate) ui_plugin: bool,
    /// Run every check the install makes before it changes anything and
    /// print one CHECK line per verdict; change nothing (hidden).
    #[arg(long = "check-only", hide = true)]
    pub(crate) check_only: bool,
}

fn parse_count(text: &str) -> Result<usize, String> {
    match text.parse() {
        Ok(count @ 1..=99) => Ok(count),
        _ => Err("expected a number from 1 to 99".into()),
    }
}

impl Command {
    /// Which options for the choice of a printer this command can use. The
    /// match has no default, so that a new command has to decide.
    pub(crate) fn accepts(&self) -> Accepts {
        match self {
            Command::List | Command::Ports { .. } => Accepts::LIST,
            Command::Info | Command::Id => Accepts::PRINTER,
            Command::Gui { .. } | Command::SupportReport { .. } => Accepts::USB,
            Command::Settings(args) => args.action.accepts(),
            Command::Logos { action } => action.accepts(),
            Command::Status
            | Command::Query(_)
            | Command::Check(_)
            | Command::Doctor
            | Command::Backup(_)
            | Command::Restore(_) => Accepts::ANSWERS,
            Command::Print(_)
            | Command::Text(_)
            | Command::Barcode(_)
            | Command::Qr(_)
            | Command::Pdf417(_)
            | Command::Image(_)
            | Command::Test(_)
            | Command::NameSlip(_)
            | Command::Init(_)
            | Command::Cut(_)
            | Command::Feed(_)
            | Command::Drawer(_)
            | Command::Beep(_)
            | Command::Send(_) => Accepts::DATA,
            Command::Monitor { .. }
            | Command::Examples { .. }
            | Command::Decode(_)
            | Command::Render(_)
            | Command::Emulate(_)
            | Command::Install(_)
            | Command::Identify { .. }
            | Command::SerialFlag { .. }
            | Command::UsbIds { .. }
            | Command::Uninstall { .. }
            | Command::Queues
            | Command::QueueSettings(_)
            | Command::Jobs { .. }
            | Command::Completions { .. }
            | Command::Driver { .. } => Accepts::NONE,
        }
    }
}

#[derive(Args)]
pub(crate) struct CheckArgs {
    /// Output format: "nagios" for Nagios, Icinga and Checkmk, "prometheus"
    /// for node_exporter or windows_exporter, "json" like --json. Without
    /// this option it is nagios.
    #[arg(long, value_enum)]
    pub(crate) format: Option<CheckFormat>,
    /// Seconds after which a document that is still not printed counts as
    /// stuck (1 to 604800).
    #[arg(
        long,
        value_name = "SECONDS",
        default_value_t = 120,
        value_parser = clap::value_parser!(u64).range(1..=604_800)
    )]
    pub(crate) stuck_after: u64,
    /// Also ask the printer for paper, cover and errors. It is never asked
    /// while Windows is printing. A printer on the network and a simulated
    /// one are always asked.
    #[arg(long)]
    pub(crate) query: bool,
    /// Write the result to this file, which is replaced in one step, and not
    /// to stdout. For the textfile collector of node_exporter.
    #[arg(long, value_name = "FILE")]
    pub(crate) output: Option<String>,
    /// Check again every so many seconds (1 to 86400) until the program is
    /// stopped. With JSON, every result is a document on a line of its own.
    #[arg(
        long,
        value_name = "SECONDS",
        value_parser = clap::value_parser!(u64).range(1..=86_400)
    )]
    pub(crate) watch: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum CheckFormat {
    Nagios,
    Prometheus,
    Json,
}

#[derive(Subcommand)]
pub(crate) enum DriverAction {
    /// List the installed Rongta Receipt drivers, how each compares with this
    /// version, and the queues that use it (Windows; read-only).
    List,
    /// Print or write the generated GPD for a paper width and resolution.
    Gpd {
        /// Paper width in mm (58, 76 or 80; see `driver models`).
        #[arg(long, default_value_t = 80)]
        paper: u32,
        /// Resolution in dpi (203, or 180 for 80 mm).
        #[arg(long, default_value_t = 203)]
        dpi: u32,
        /// Destination file; stdout when omitted or `-`.
        #[arg(long)]
        file: Option<String>,
    },
    /// List the known printer models and driver variants.
    Models,
}

#[derive(Subcommand)]
pub(crate) enum PortsAction {
    /// List the printers' ports and queues (the default).
    List,
}

#[derive(Subcommand)]
pub(crate) enum UsbIdsAction {
    /// List the handled USB IDs (the default).
    List,
    /// Allow one more USB ID (VID:PID).
    Add {
        #[arg(value_name = "VID:PID", value_parser = parse_include_id)]
        usb_id: (u16, u16),
    },
    /// Remove an allowed USB ID (VID:PID).
    Remove {
        #[arg(value_name = "VID:PID", value_parser = parse_include_id)]
        usb_id: (u16, u16),
    },
}

/// A USB ID an administrator may allow (strict VID:PID, known, not Rongta's own).
pub(crate) fn parse_include_id(text: &str) -> Result<(u16, u16), String> {
    rongta_usb::usb_ids::parse_opt_in(text)
}

#[derive(Subcommand)]
pub(crate) enum SerialFlagAction {
    /// Show whether the flag is set.
    Status,
    /// Remove the flag. Unplug and replug the printers afterwards.
    Remove,
}

#[derive(Subcommand)]
pub(crate) enum MonitorAction {
    /// Remove the port monitor registration and its DLL.
    Uninstall,
    /// Show whether a monitor named "RongtaUSB Printer Monitor" is
    /// registered. The exit status is 0 either way. The vendor's monitor has
    /// the same name.
    Status,
}

/// Parse a command line without the program name.
#[cfg(test)]
pub(crate) fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(std::iter::once("wrongta-tool").chain(args.iter().copied()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::target::Target;
    use clap::CommandFactory;

    #[test]
    fn the_help_banner_names_wrongta() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("Wrongta Printer Tool"), "{help}");
    }

    #[test]
    fn include_ids_are_parsed_strictly() {
        match parse(&["install", "--include-id", "04B8:0202", "--include-id", "0a5f:00dc"])
            .unwrap()
            .command
        {
            Command::Install(InstallArgs { include_id, .. }) => {
                assert_eq!(include_id, vec![(0x04B8, 0x0202), (0x0A5F, 0x00DC)]);
            }
            _ => panic!("not install"),
        }
        for bad in ["04B8-0202", "04B8:202", "1234:5678", "0FE6:811E", " 04B8:0202", "x"] {
            assert!(parse(&["install", "--include-id", bad]).is_err(), "{bad}");
            assert!(parse(&["usb-ids", "add", bad]).is_err(), "{bad}");
        }
        assert!(parse(&["usb-ids"]).is_ok());
        assert!(parse(&["usb-ids", "list"]).is_ok());
        match parse(&["usb-ids", "remove", "04B8:0202"]).unwrap().command {
            Command::UsbIds {
                action: Some(UsbIdsAction::Remove { usb_id }),
            } => assert_eq!(usb_id, (0x04B8, 0x0202)),
            _ => panic!("not usb-ids remove"),
        }
        // The global --id (device identity) is understood next to it and
        // refused afterwards, with a message that says so.
        let cli = parse(&["usb-ids", "add", "04B8:0202", "--id", "serial:1"]).unwrap();
        assert_eq!(cli.command.accepts(), Accepts::NONE);
    }

    #[test]
    fn commands_that_change_windows_take_no_printer() {
        for args in [
            &["uninstall"][..],
            &["uninstall", "--monitor"],
            &["install"],
            &["usb-ids", "remove", "04B8:0202"],
            &["serial-flag", "remove"],
            &["monitor", "uninstall"],
            &["queue-settings", "Till", "--set", "buzzer=V1"],
        ] {
            for option in [
                ["--port", "P"],
                ["--id", "x"],
                ["--host", "10.0.0.5"],
                ["--queue", "Till"],
                ["--simulate", "ok"],
            ] {
                let cli = parse(&[args, &option].concat()).unwrap();
                let failure = Target::from_cli(&cli, args[0], cli.command.accepts()).unwrap_err();
                assert_eq!(failure.kind, crate::error::Kind::Usage, "{args:?} {option:?}");
            }
        }
    }

    #[test]
    fn a_command_is_named_as_it_was_typed() {
        let name = |args: &[&str]| {
            let words = std::iter::once("wrongta-tool").chain(args.iter().copied());
            command_name(&Cli::command().try_get_matches_from(words).unwrap())
        };
        assert_eq!(name(&["--json", "settings", "set", "density", "3"]), "settings set");
        assert_eq!(name(&["list"]), "list");
    }

    #[test]
    fn a_request_for_json_is_found_in_a_wrong_command_line() {
        let asks = |line: &str| asks_for_json(line.split(' ').map(Into::into));
        for line in [
            "tool --json nope",
            "tool check --nope --json",
            "tool check --format json --nope",
            "tool check --format=json --nope",
        ] {
            assert!(asks(line), "{line}");
        }
        for line in [
            "tool nope",
            "tool check --format nagios --nope",
            "tool text --nope -- --json",
            "tool check --format",
        ] {
            assert!(!asks(line), "{line}");
        }
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn id_is_accepted_after_the_subcommand() {
        let cli = parse(&["test", "--id", "serial:ABC123"]).unwrap();
        assert_eq!(cli.id.as_deref(), Some("serial:ABC123"));
        let cli = parse(&["--id", "serial:ABC123", "test"]).unwrap();
        assert_eq!(cli.id.as_deref(), Some("serial:ABC123"));
        let cli = parse(&["settings", "set", "density", "3", "--id", "SN-1"]).unwrap();
        assert_eq!(cli.id.as_deref(), Some("SN-1"));
        match cli.command {
            Command::Settings(SettingsArgs {
                action: SettingsAction::Set { pairs, .. },
                ..
            }) => assert_eq!(pairs, &["density", "3"]),
            _ => panic!("wrong command"),
        }
        let cli = parse(&[
            "status",
            "--port",
            "RongtaUSB PORT:SN-1",
            "--timeout",
            "500",
        ])
        .unwrap();
        assert_eq!(cli.port.as_deref(), Some("RongtaUSB PORT:SN-1"));
        assert_eq!(cli.timeout(), Duration::from_millis(500));
    }

    #[test]
    fn port_and_id_conflict() {
        // clap refuses both on one level; across levels the selector does.
        assert!(parse(&["test", "--port", "P", "--id", "serial:1"]).is_err());
        assert!(parse(&["--port", "P", "--id", "serial:1", "test"]).is_err());
        for args in [
            &["--port", "P", "test", "--id", "serial:1"][..],
            &["--id", "serial:1", "test", "--port", "P"][..],
        ] {
            if let Ok(cli) = parse(args) {
                let accepts = cli.command.accepts();
                assert!(Target::from_cli(&cli, "test", accepts).is_err(), "{args:?}");
            }
        }
    }

    #[test]
    fn timeout_is_bounded() {
        assert!(parse(&["--timeout", "0", "status"]).is_err());
        assert!(parse(&["--timeout", "4294967295", "status"]).is_err());
        assert!(parse(&["--timeout", "4294967296", "status"]).is_err());
        assert!(parse(&["--timeout", "-1", "status"]).is_err());
        let cli = parse(&["--timeout", "3600000", "status"]).unwrap();
        assert_eq!(cli.timeout(), Duration::from_secs(3600));
        assert_eq!(
            parse(&["status"]).unwrap().timeout(),
            Duration::from_secs(3)
        );
    }

    #[test]
    fn ports_lists_and_has_no_delete_any_more() {
        assert!(matches!(
            parse(&["ports"]).unwrap().command,
            Command::Ports { action: None }
        ));
        assert!(matches!(
            parse(&["ports", "list"]).unwrap().command,
            Command::Ports {
                action: Some(PortsAction::List)
            }
        ));
        // The installer removes the old port store, so `ports delete` is no longer supported.
        assert!(parse(&["ports", "delete", "RongtaUSB PORT:ID-5_1_0_2"]).is_err());
    }

    #[test]
    fn send_needs_exactly_one_payload() {
        assert!(parse(&["send"]).is_err());
        assert!(parse(&["send", "--hex", "1b", "--text", "x"]).is_err());
        assert!(parse(&["send", "--text", "x"]).is_ok());
        assert!(parse(&["send", "--hex", "1b 40"]).is_ok());
        assert!(parse(&["send", "--file", "-", "--output", "x"]).is_ok());
        assert!(parse(&["send", "--file", "-", "--text", "x"]).is_err());
    }

    #[test]
    fn negative_values_are_values_and_known_options_are_options() {
        let args = ["settings", "set", "black_mark_print_position", "-20", "density", "3", "--apply"];
        let Command::Settings(SettingsArgs {
            action: SettingsAction::Set { pairs, apply, .. },
            ..
        }) = parse(&args).unwrap().command
        else {
            panic!("expected settings set");
        };
        assert_eq!(pairs, ["black_mark_print_position", "-20", "density", "3"]);
        assert!(apply);
        assert!(parse(&["settings", "set", "density"]).is_err());
        assert!(parse(&["settings", "set", "density", "3", "--aply"]).is_err());
    }

    /// clap gives a command's own argument and a global option of the same
    /// name one value: `settings get density` would choose the printer
    /// "density".
    #[test]
    fn no_argument_takes_the_name_of_a_global_option() {
        fn check(command: &clap::Command, global: &[clap::Id]) {
            for arg in command.get_arguments().filter(|arg| !arg.is_global_set()) {
                assert!(!global.contains(arg.get_id()), "{} {arg}", command.get_name());
            }
            let own = command.get_arguments().filter(|arg| arg.is_global_set());
            let global = [global, &own.map(|arg| arg.get_id().clone()).collect::<Vec<_>>()].concat();
            for sub in command.get_subcommands() {
                check(sub, &global);
            }
        }
        check(&<Cli as clap::CommandFactory>::command(), &[]);
    }
}
