//! The command line: every command, option and help text.

use std::time::Duration;

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{ArgMatches, Args, Parser, Subcommand};
use rongta_app::net::NetAddress;
use rongta_app::sim::SimState;
use rongta_driver::queues::QueueInfo;
use rongta_escpos::CutMode;
use rongta_settings::ConfigGroup;

use crate::error::{Outcome, EXIT_STATUS_HELP};
use crate::queues::{find_queue, find_queue_on};
use crate::target::Accepts;

/// Largest accepted `--timeout` (one hour), in milliseconds.
pub(crate) const MAX_TIMEOUT_MS: u64 = 3_600_000;

const TARGET: &str = "Which printer";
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
    /// Send through this Windows print queue instead of directly to the
    /// printer.
    // The positional QUEUE of other commands has the name `queue`.
    #[arg(
        long = "queue",
        id = "target_queue",
        global = true,
        value_name = "NAME",
        help_heading = TARGET,
        hide = true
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
    /// escaped, so every shell reads it correctly.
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
    /// Print a short ESC/POS test receipt and cut (not the printer's
    /// built-in self test, which only the GUI sends).
    Test,
    /// Initialize the printer (ESC @).
    Init,
    /// Feed paper and cut.
    Cut {
        /// Lines to feed before the cut (0-255).
        #[arg(long, default_value_t = 1)]
        feed: u8,
        /// Cut type.
        #[arg(long, value_enum, default_value_t = CutArg::Partial)]
        mode: CutArg,
    },
    /// Send raw bytes: hex ("1b 40 0a") or text.
    ///
    /// The data is checked first. A command that is forbidden or incomplete
    /// is refused. Commands that change the printer's settings or memory or
    /// act at once need --yes or a yes on the terminal.
    Send {
        /// Bytes with two hex digits each. Spaces and commas between them are
        /// ignored; "0x" is not accepted (e.g. "1b 40 0a" or "1B400A").
        #[arg(long, conflicts_with = "text", required_unless_present = "text")]
        hex: Option<String>,
        /// Text sent as its raw UTF-8 bytes, without code-page conversion
        /// and without a trailing line feed.
        #[arg(long)]
        text: Option<String>,
        /// Send commands that change the printer or act at once without
        /// asking.
        #[arg(long)]
        yes: bool,
    },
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

#[derive(Args)]
pub(crate) struct QueueSettingsArgs {
    #[command(flatten)]
    pub(crate) choice: QueueChoice,
    /// SETTING=OPTION to select, e.g. buzzer=V1, cut_mode=NoCut or
    /// drawer_kick=V0 (run without --set to list the options the queue
    /// offers). Repeatable.
    #[arg(long = "set", value_name = "SETTING=OPTION")]
    pub(crate) set: Vec<String>,
    /// Save the settings of one queue to a file (overwritten), or to stdout
    /// for `-`.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["set", "import"])]
    pub(crate) export: Option<String>,
    /// Take the queue settings from a file that --export or `backup` made.
    /// Only differences are written, and a queue that lacks one of the
    /// options is not changed.
    #[arg(long, value_name = "FILE", conflicts_with = "set")]
    pub(crate) import: Option<String>,
    /// The queue's default for every user instead of your own settings.
    /// Showing and exporting it needs no elevation, changing it does.
    #[arg(long)]
    pub(crate) all_users: bool,
}

#[derive(Args)]
pub(crate) struct BackupArgs {
    /// File to write (overwritten), or `-` for stdout.
    pub(crate) file: String,
    /// Also write the Wi-Fi key, in plain text. Everybody who can read the
    /// file can then use the network.
    #[arg(long)]
    pub(crate) with_secrets: bool,
    #[command(flatten)]
    pub(crate) queue: PrinterQueue,
    /// The queue's default for every user instead of your own settings.
    #[arg(long)]
    pub(crate) all_users: bool,
}

#[derive(Args)]
pub(crate) struct RestoreArgs {
    /// A file that `backup` or `queue-settings --export` made.
    pub(crate) file: String,
    /// Show what would change, and change nothing.
    #[arg(long)]
    pub(crate) dry_run: bool,
    /// Restore without asking first.
    #[arg(long)]
    pub(crate) yes: bool,
    /// Also take the network addresses (IP, mask, gateway, MAC) from the
    /// backup of another printer. Right when this printer replaces that one,
    /// because two printers with the same address disturb each other.
    #[arg(long)]
    pub(crate) with_addresses: bool,
    #[command(flatten)]
    pub(crate) queue: PrinterQueue,
    /// Change the queue's default for every user instead of your own
    /// settings (run elevated). The cash drawer and the panel buttons can
    /// only be restored this way.
    #[arg(long)]
    pub(crate) all_users: bool,
}

/// The print queue that belongs to the chosen printer.
#[derive(Args)]
#[group(multiple = false)]
pub(crate) struct PrinterQueue {
    /// Name of the print queue. Only needed when the port of the printer has
    /// several Rongta queues, or for a network printer.
    #[arg(long, value_name = "QUEUE")]
    pub(crate) print_queue: Option<String>,
    /// Leave the settings of the print queue out.
    #[arg(long)]
    pub(crate) no_queue: bool,
}

/// Which print queues a command works on.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub(crate) struct QueueChoice {
    /// Name of the print queue, as `queues` lists it. Letter case only
    /// matters when two names differ in nothing else.
    queue: Option<String>,
    /// The Rongta queue on this Windows port instead of a name.
    #[arg(long, value_name = "USB001")]
    usb_port: Option<String>,
    /// Every Rongta queue of this PC, one after the other.
    #[arg(long)]
    all_queues: bool,
}

impl QueueChoice {
    pub(crate) fn is_all(&self) -> bool {
        self.all_queues
    }

    /// The names of the chosen queues as Windows writes them.
    pub(crate) fn names(&self, queues: &[QueueInfo]) -> Outcome<Vec<String>> {
        if let Some(name) = &self.queue {
            return Ok(vec![find_queue(queues, name)?.name.clone()]);
        }
        if let Some(port) = &self.usb_port {
            return Ok(vec![find_queue_on(queues, port)?.name.clone()]);
        }
        let all: Vec<String> = queues.iter().filter(|q| q.rongta).map(|q| q.name.clone()).collect();
        if all.is_empty() {
            return Err("no Rongta print queues installed".into());
        }
        Ok(all)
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
            Command::Status
            | Command::Check(_)
            | Command::Doctor
            | Command::Backup(_)
            | Command::Restore(_) => Accepts::ANSWERS,
            Command::Test | Command::Init | Command::Cut { .. } | Command::Send { .. } => {
                Accepts::DATA
            }
            Command::Monitor { .. }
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
pub(crate) enum JobsAction {
    /// List the documents of one queue, or of all Rongta queues.
    List(OneQueue),
    /// Remove a document from its queue. One that is being printed can stop
    /// in the middle of a receipt.
    Cancel(JobChoice),
    /// Keep a document from printing. The documents behind it go on.
    Pause(JobChoice),
    /// Let a paused document print.
    Resume(JobChoice),
    /// Print a document again from its beginning. What was already printed
    /// comes out a second time.
    Restart(JobChoice),
}

#[derive(Args)]
pub(crate) struct JobChoice {
    /// Number of the document, as `jobs` lists it.
    #[arg(value_name = "NUMBER")]
    pub(crate) document: u32,
    #[command(flatten)]
    pub(crate) queue: OneQueue,
}

/// One print queue, by its name or its port.
#[derive(Args, Default)]
#[group(multiple = false)]
pub(crate) struct OneQueue {
    /// Name of the print queue, as `queues` lists it.
    queue: Option<String>,
    /// The Rongta queue on this Windows port instead of a name.
    #[arg(long, value_name = "USB001")]
    usb_port: Option<String>,
}

impl OneQueue {
    pub(crate) fn is_given(&self) -> bool {
        self.queue.is_some() || self.usb_port.is_some()
    }

    /// The name of the chosen queue as Windows writes it, `None` without a
    /// choice.
    pub(crate) fn name(&self, queues: &[QueueInfo]) -> Outcome<Option<String>> {
        let queue = match (&self.queue, &self.usb_port) {
            (Some(name), _) => find_queue(queues, name)?,
            (None, Some(port)) => find_queue_on(queues, port)?,
            (None, None) => return Ok(None),
        };
        Ok(Some(queue.name.clone()))
    }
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
        /// Destination file; stdout when omitted.
        #[arg(long)]
        file: Option<String>,
    },
    /// List the known printer models and driver variants.
    Models,
}

#[derive(Args)]
pub(crate) struct SettingsArgs {
    /// Use the default profile, also when a printer is connected.
    #[arg(long = "default", id = "default_profile", global = true)]
    pub(crate) default_profile: bool,
    #[command(subcommand)]
    pub(crate) action: SettingsAction,
}

#[derive(Subcommand)]
pub(crate) enum SettingsAction {
    /// Show every setting and its current value, and the file they are in.
    List,
    /// Print the value of one setting in the form that `set` takes.
    Get {
        /// Setting name, e.g. "paper_width" (see `settings describe`).
        #[arg(value_name = "ID")]
        setting: String,
        /// Allow a secret setting (the Wi-Fi key).
        #[arg(long)]
        with_secrets: bool,
    },
    /// Explain a setting: what it does, which values it accepts, and what
    /// sends it to the printer. Without a name, all of them.
    Describe {
        /// Setting name, e.g. "paper_width".
        #[arg(value_name = "ID")]
        setting: Option<String>,
    },
    /// Save settings, or send a mode that the queue keeps once (--apply).
    ///
    /// Several settings are saved together: when one value is wrong, nothing
    /// is changed.
    Set {
        /// Setting names, each followed by its new value: a whole number
        /// without a unit ("12"), on/off/true/false/yes/no/1/0 for switches,
        /// or the number or name of a choice. `settings describe ID` lists
        /// what a setting accepts.
        #[arg(
            value_names = ["ID", "VALUE"],
            num_args = 2..,
            required = true,
            allow_negative_numbers = true
        )]
        pairs: Vec<String>,
        /// Also send the profile's mode settings to the printer. A mode that
        /// belongs to the queue is sent too, without saving it. Only modes
        /// with an ESC/POS command support this option.
        #[arg(long)]
        apply: bool,
    },
    /// Send the profile's mode settings to the printer. They last until the
    /// next job or until the printer is switched off.
    Apply,
    /// Send one group of values into the printer's own configuration.
    ///
    /// Shows the values, the exact bytes and a warning first, and then asks
    /// for the name of the group. The printer keeps the values and cannot
    /// report them back. Not available for network printers.
    SendGroup {
        /// black-mark, paper-save, print-width-mode, ethernet-address,
        /// ethernet-mac-address or sound-and-light-alarm.
        #[arg(value_parser = parse_group)]
        group: ConfigGroup,
        /// Confirm without a question, for scripts: repeat the name of the
        /// group.
        #[arg(long, value_name = "GROUP", value_parser = parse_group)]
        confirm: Option<ConfigGroup>,
    },
    /// Show what differs from the built-in defaults, from a file, or from
    /// the settings of another printer.
    Diff {
        /// Settings file or backup to compare with. Settings it does not
        /// have are not compared.
        #[arg(long, conflicts_with = "printer")]
        file: Option<String>,
        /// Identity of the other printer, as `list` shows it. It has to be
        /// connected or to have saved settings.
        #[arg(long, value_name = "IDENTITY")]
        printer: Option<String>,
    },
    /// Check a settings file or a backup without using it. The exit status
    /// is 1 when a line cannot be used.
    Validate {
        /// File to check.
        file: String,
    },
    /// Take the values of a settings file into the profile.
    ///
    /// Settings that the file does not have keep their value. A file with a
    /// line that cannot be used changes nothing. Settings that Windows keeps
    /// in the print queue are skipped and reported.
    Import {
        /// File to read (as written by `settings export`).
        #[arg(long)]
        file: String,
    },
    /// Write the settings to a file, without the Wi-Fi key unless
    /// --with-secrets is given.
    Export {
        /// File to write (overwritten), or "-" for stdout.
        #[arg(long)]
        file: String,
        /// Include the Wi-Fi key in plain text.
        #[arg(long)]
        with_secrets: bool,
    },
    /// Copy the settings to another printer's file on this PC. That printer
    /// keeps its own network addresses, and nothing is sent to it.
    Copy {
        /// Identity of the other printer, as `list` shows it. It has to be
        /// connected or to have saved settings.
        #[arg(long, value_name = "IDENTITY")]
        to: String,
    },
    /// Store the settings for the selected printer (or the default profile),
    /// so that it has a file of its own.
    Save,
    /// Like `list`, but only for a connected printer.
    Load,
    /// Restore and store the defaults for the selected printer (or the
    /// default profile).
    Reset,
}

impl SettingsAction {
    fn accepts(&self) -> Accepts {
        match self {
            // They only read a table or a file.
            SettingsAction::Describe { .. } | SettingsAction::Validate { .. } => Accepts::NONE,
            // The printer's own configuration is never written over the
            // network, where a wrong address could not be repaired.
            SettingsAction::SendGroup { .. } => Accepts::PRINTER,
            SettingsAction::List
            | SettingsAction::Get { .. }
            | SettingsAction::Set { .. }
            | SettingsAction::Apply
            | SettingsAction::Diff { .. }
            | SettingsAction::Import { .. }
            | SettingsAction::Export { .. }
            | SettingsAction::Copy { .. }
            | SettingsAction::Save
            | SettingsAction::Load
            | SettingsAction::Reset => Accepts::ANSWERS,
        }
    }
}

/// The name of a configuration group on the command line, e.g. `black-mark`.
pub(crate) fn group_name(group: ConfigGroup) -> String {
    group.label().to_lowercase().replace(' ', "-")
}

fn parse_group(name: &str) -> Result<ConfigGroup, String> {
    ConfigGroup::ALL
        .into_iter()
        .find(|group| group_name(*group) == name)
        .ok_or_else(|| format!("choose one of {}", ConfigGroup::ALL.map(group_name).join(", ")))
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
    }

    #[test]
    fn queue_settings_parses_queue_names_after_separator() {
        for name in ["--all-users", "Kitchen Receipt Printer"] {
            let cli = Cli::try_parse_from([
                "wrongta-tool",
                "queue-settings",
                "--set",
                "buzzer=V1",
                "--set",
                "cut_mode=NoCut",
                "--all-users",
                "--",
                name,
            ])
            .unwrap();
            let Command::QueueSettings(args) = cli.command else {
                panic!("expected queue-settings");
            };
            assert_eq!(args.choice.queue.as_deref(), Some(name));
            assert_eq!(args.set, ["buzzer=V1", "cut_mode=NoCut"]);
            assert!(args.all_users);
        }
    }

    #[test]
    fn queue_settings_need_exactly_one_choice_of_queues() {
        let queues = ["Till", "Kitchen", "Office"].map(|name| QueueInfo {
            name: name.into(),
            ports: format!("USB00{}", name.len()),
            rongta: name != "Office",
        });
        let names = |args: &[&str]| match parse(&[&["queue-settings"], args].concat()) {
            Ok(cli) => match cli.command {
                Command::QueueSettings(args) => args.choice.names(&queues).unwrap(),
                _ => panic!("expected queue-settings"),
            },
            Err(_) => Vec::new(),
        };
        assert_eq!(names(&["till"]), ["Till"]);
        assert_eq!(names(&["--usb-port", "usb007"]), ["Kitchen"]);
        assert_eq!(names(&["--all-queues"]), ["Till", "Kitchen"]);
        // clap refuses these.
        assert!(names(&[]).is_empty());
        assert!(names(&["Till", "--all-queues"]).is_empty());
        assert!(names(&["Till", "--usb-port", "USB007"]).is_empty());
    }

    #[test]
    fn a_group_is_sent_and_confirmed_by_name() {
        let group = |args: &[&str]| match parse(&[&["settings", "send-group"], args].concat()) {
            Ok(Cli {
                command:
                    Command::Settings(SettingsArgs {
                        action: SettingsAction::SendGroup { group, confirm },
                        ..
                    }),
                ..
            }) => Some((group, confirm)),
            _ => None,
        };
        let help = <Cli as clap::CommandFactory>::command()
            .find_subcommand_mut("settings")
            .and_then(|c| c.find_subcommand_mut("send-group"))
            .map(|c| c.render_long_help().to_string())
            .unwrap();
        for wanted in ConfigGroup::ALL {
            let name = group_name(wanted);
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-'), "{name}");
            assert!(help.contains(&name), "{name}");
            assert_eq!(group(&[&name]), Some((wanted, None)));
            assert_eq!(group(&[&name, "--confirm", &name]), Some((wanted, Some(wanted))));
        }
        assert_eq!(group(&["black mark"]), None);
        assert_eq!(group(&["black-mark", "--confirm", "yes"]), None);
        assert_eq!(group(&["black-mark", "--confirm", ""]), None);
    }

    #[test]
    fn negative_values_are_values_and_known_options_are_options() {
        let args = ["settings", "set", "black_mark_print_position", "-20", "density", "3", "--apply"];
        let Command::Settings(SettingsArgs {
            action: SettingsAction::Set { pairs, apply },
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
