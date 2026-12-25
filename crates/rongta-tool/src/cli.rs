//! The command line: every command, option and help text.

use std::time::Duration;

use clap::{Parser, Subcommand};
use rongta_escpos::CutMode;

use crate::select::Selector;

/// Largest accepted `--timeout` (one hour), in milliseconds.
pub(crate) const MAX_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Parser)]
#[command(
    name = "wrongta-tool",
    version,
    about = "Wrongta Printer Tool: configure and test Rongta receipt printers",
    after_help = "--port, --id and --timeout are used by info, status, test, init, cut, send, \
id and settings (--timeout only for device I/O: status, test, init, cut, send, settings \
apply, settings set --apply). Every other command ignores them.\n\n\
Exit status: 0 on success, 1 on error (message on stderr), 2 on a usage error."
)]
pub(crate) struct Cli {
    /// Target port name, exactly as listed (case-sensitive), e.g.
    /// "RongtaUSB PORT:SN-ABC123". Only device and settings commands use it.
    #[arg(long, global = true, conflicts_with = "id")]
    pub(crate) port: Option<String>,
    /// Target device identity, e.g. "serial:ABC123", "instance:5&1&0" or a
    /// port token such as "SN-ABC123" or "ID-5&1&0" (case-sensitive; quote
    /// values with `&`). Only device and settings commands use it.
    #[arg(long, global = true)]
    pub(crate) id: Option<String>,
    /// I/O and device-lock timeout in milliseconds (1 to 3600000). Used by
    /// the commands that talk to the printer; `status` may take several
    /// times this long (4 registers; a timeout fails a register at once, an
    /// invalid answer is retried once).
    #[arg(
        long,
        global = true,
        default_value_t = 3000,
        value_parser = clap::value_parser!(u64).range(1..=MAX_TIMEOUT_MS)
    )]
    pub(crate) timeout: u64,
    #[command(subcommand)]
    pub(crate) command: Command,
}

impl Cli {
    pub(crate) fn selector(&self) -> Result<Selector<'_>, String> {
        Selector::from_options(self.port.as_deref(), self.id.as_deref())
    }

    pub(crate) fn timeout(&self) -> Duration {
        // The parser bounds the value to 1..=MAX_TIMEOUT_MS; rongta-usb
        // additionally saturates the conversion to Win32 milliseconds.
        Duration::from_millis(self.timeout.clamp(1, MAX_TIMEOUT_MS))
    }
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List connected printers with their stable identities.
    List,
    /// Show detailed information for one printer.
    Info,
    /// Query printer status (DLE EOT 1-4); exits 1 unless all four answer.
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
    Send {
        /// Bytes as two-digit hex pairs; spaces and commas are ignored, no
        /// "0x" prefixes (e.g. "1b 40 0a" or "1B400A").
        #[arg(long, conflicts_with = "text", required_unless_present = "text")]
        hex: Option<String>,
        /// Text sent as its raw UTF-8 bytes, without code-page conversion
        /// and without a trailing line feed.
        #[arg(long)]
        text: Option<String>,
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
    /// with the USB port Windows gave each one and the Windows queues that
    /// print to it.
    Ports {
        #[command(subcommand)]
        action: Option<PortsAction>,
    },
    /// Launch the graphical version of the tool (wrongta-gui next to this
    /// program, else in %ProgramFiles%\Wrongta). Exits once it has started.
    Gui {
        /// Use simulated printers (no hardware needed). Saved settings and
        /// the Windows page still act on the real system.
        #[arg(long)]
        demo: bool,
    },
    /// Copy the program files to %ProgramFiles%\Wrongta, install the driver,
    /// and create one queue per connected RP332 on the USB port Windows
    /// gave it (USB001, ...). No port monitor is installed (Windows, run
    /// elevated). Asks before changing any Windows setting.
    Install {
        /// Also handle printers with this USB ID (VID:PID, for example
        /// 0FE6:8800; repeatable). Only Rongta's own ID 0FE6:811E is handled
        /// without this. The ID must be one of the driver's known receipt
        /// printer IDs and stays allowed for later runs (see usb-ids).
        #[arg(long = "include-id", value_name = "VID:PID", value_parser = parse_include_id)]
        include_id: Vec<(u16, u16)>,
        /// Also register the OEM UI plug-in (wrongta_ui.dll) with the driver
        /// (diagnostics; hidden; off by default).
        #[arg(long = "ui-plugin", hide = true)]
        ui_plugin: bool,
        /// Run every check the install makes before it changes anything and
        /// print one CHECK line per verdict; change nothing (hidden).
        #[arg(long = "check-only", hide = true)]
        check_only: bool,
    },
    /// Print a "which printer is this?" receipt through a queue, after
    /// asking (Windows).
    Identify {
        /// Name of the print queue.
        queue: String,
    },
    /// Show or remove Windows' IgnoreHWSerNum flag for the connected
    /// RP332 model (Windows, remove needs elevation).
    SerialFlag {
        #[command(subcommand)]
        action: SerialFlagAction,
    },
    /// Show or change the extra USB IDs an administrator allowed (Windows;
    /// add and remove run elevated). Rongta's own ID 0FE6:811E needs no entry.
    UsbIds {
        #[command(subcommand)]
        action: Option<UsbIdsAction>,
    },
    /// Remove the print queues that use a Rongta driver (Windows, run
    /// elevated; no confirmation). Drivers, program files and settings stay.
    Uninstall {
        /// Also remove the port monitor registration and System32\rongta_mon.dll.
        #[arg(long)]
        monitor: bool,
    },
    /// List the installed Rongta print queues (Windows).
    Queues,
    /// Show or change the Windows settings of a Rongta print queue: the 9
    /// print ticket settings (cut, feed, buzzer, code page, font, Chinese
    /// mode, left margin, alignment, inverse), which the queue alone keeps,
    /// and its 2 printer properties (cash drawer, panel buttons). The
    /// printer properties belong to the queue for every user: changing them
    /// needs --all-users and an elevated run.
    QueueSettings {
        /// Exact queue name, as `queues` lists it.
        queue: String,
        /// SETTING=OPTION to select, e.g. buzzer=V1, cut_mode=NoCut or
        /// drawer_kick=V0 (run without --set to list the options the queue
        /// offers). Repeatable.
        #[arg(long = "set", value_name = "SETTING=OPTION")]
        set: Vec<String>,
        /// The queue's default for every user instead of your own settings:
        /// without --set it shows that default (no elevation needed), with
        /// --set it changes it (run elevated).
        #[arg(long)]
        all_users: bool,
    },
    /// Read, apply or persist printer settings.
    Settings {
        #[command(subcommand)]
        action: SettingsAction,
    },
    /// Inspect the generated Windows driver data.
    Driver {
        #[command(subcommand)]
        action: DriverAction,
    },
}

#[derive(Subcommand)]
pub(crate) enum DriverAction {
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

#[derive(Subcommand)]
pub(crate) enum SettingsAction {
    /// Show every setting and its current value.
    List,
    /// Send the profile's mode settings to the selected printer.
    Apply,
    /// Store the settings for the selected port (or the default profile).
    Save,
    /// Show where the selected port's settings are stored, and their values.
    Load,
    /// Write settings to an INI file (includes the Wi-Fi key in plain
    /// text).
    Export {
        /// Destination INI file (overwritten).
        #[arg(long)]
        file: String,
    },
    /// Import an INI file into the selected printer's profile or the default
    /// profile. The import reports settings it skips because Windows keeps
    /// them in the print queue.
    Import {
        /// INI file to read (as written by `settings export`).
        #[arg(long)]
        file: String,
    },
    /// Save a profile setting or use --apply to send a queue mode once.
    Set {
        /// Setting id, e.g. "density" (see `settings list`).
        #[arg(value_name = "ID")]
        setting: String,
        /// New value: a bare integer ("12", no unit), on/off/true/false/
        /// yes/no/1/0 for toggles, or an option label (case-insensitive) or
        /// number for choices.
        value: String,
        /// Send the profile's mode settings. If the selected mode belongs
        /// to the queue, send it too without saving it. Only modes with an
        /// ESC/POS command support this option.
        #[arg(long)]
        apply: bool,
    },
    /// Restore and store the defaults for the selected port (or the default
    /// profile).
    Reset,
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
    /// registered (always exits 0; the vendor's monitor has the same name).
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
            Command::Install { include_id, .. } => {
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
        // The global --id (device identity) still works next to it.
        assert!(parse(&["usb-ids", "add", "04B8:0202", "--id", "serial:1"]).is_ok());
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
            Command::Settings {
                action: SettingsAction::Set { setting, value, .. },
            } => assert_eq!((setting.as_str(), value.as_str()), ("density", "3")),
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
                assert!(cli.selector().is_err(), "{args:?}");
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
            let Command::QueueSettings { queue, set, all_users } = cli.command else {
                panic!("expected queue-settings");
            };
            assert_eq!(queue, name);
            assert_eq!(set, ["buzzer=V1", "cut_mode=NoCut"]);
            assert!(all_users);
        }
    }
}
