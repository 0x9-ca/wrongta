//! `wrongta-tool` - command-line replacement for Rongta's `PrinterTool`.
//!
//! The original GUI app (PrinterTool.exe + ToolUseDll.dll) combined USB/COM/
//! LPT/network device access with ESC/POS configuration dialogs and logo or
//! firmware downloads. This tool keeps the USB device and protocol core as
//! scriptable subcommands. COM, LPT and network printers, firmware download,
//! PDF417 and page mode were not carried over; barcode, QR, logo and
//! formatted-text printing are only in `wrongta-gui`.
//!
//! Exit status: 0 on success, 1 on any error (`error: ...` on stderr), 2 for
//! a command-line usage error (from clap).
//!
//! Examples:
//!
//! ```text
//! wrongta-tool list
//! wrongta-tool info --port "RongtaUSB PORT:SN-ABC123"
//! wrongta-tool status --port "RongtaUSB PORT:SN-ABC123"
//! wrongta-tool test --id serial:ABC123
//! wrongta-tool send --hex "1b 40 48 65 6c 6c 6f 0a"
//! ```
//!
//! [`UsbBackend`] holds the device lock to coordinate access among Wrongta
//! programs. Windows printing does not take the lock, so the backend checks
//! each local queue on the port once. A printing flag, an unknown
//! status flag or any other active state blocks direct access.
//! Otherwise, finished jobs, paused jobs and jobs in paused queues allow
//! access.
//! If the printer option "Hold mismatched documents" is on, Windows holds
//! a job whose settings do not match the printer. A held job alone allows
//! a status query, as does a job stopped by a printer fault. A spooling
//! or restarting job counts as stopped if Windows reports a fault for it.
//! Windows can skip a held job and start the next one. A waiting job
//! (status exactly `0`) blocks the query even behind a held job unless a
//! printer fault has stopped an earlier job that Windows does not hold.
//! In a queue with one port, this exception lets users check whether the
//! printer has run out of paper while later jobs wait. In a queue with
//! several ports, any waiting job blocks the query because Windows can
//! send it to this port. Any held, stopped, waiting or active job blocks
//! all other commands. If a queue blocks access and Windows is not
//! printing normally there, the message lists each cause Windows reports
//! for the stopped job. For a queue with several ports, the message names
//! the queue because the stopped job can belong to another port.
//! A job that starts after the check can still interleave with commands.
//! The backend verifies the device identity after opening the printer and
//! uses `--timeout` for the lock wait and I/O.

mod select;

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use rongta_app::{default_settings_dir, App, UsbBackend};
use rongta_driver::driver_files::{DriverAddOptions, DEFAULT_DRIVER_ADD};
use rongta_escpos::{CutMode, EscPos};
use rongta_settings::Section;
use rongta_usb::{enumerate, UsbPrinter};

use select::{select_index, Selector};

/// Largest accepted `--timeout` (one hour), in milliseconds.
const MAX_TIMEOUT_MS: u64 = 3_600_000;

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
struct Cli {
    /// Target port name, exactly as listed (case-sensitive), e.g.
    /// "RongtaUSB PORT:SN-ABC123". Only device and settings commands use it.
    #[arg(long, global = true, conflicts_with = "id")]
    port: Option<String>,
    /// Target device identity, e.g. "serial:ABC123", "instance:5&1&0" or a
    /// port token such as "SN-ABC123" or "ID-5&1&0" (case-sensitive; quote
    /// values with `&`). Only device and settings commands use it.
    #[arg(long, global = true)]
    id: Option<String>,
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
    timeout: u64,
    #[command(subcommand)]
    command: Command,
}

impl Cli {
    fn selector(&self) -> Result<Selector<'_>, String> {
        Selector::from_options(self.port.as_deref(), self.id.as_deref())
    }

    fn timeout(&self) -> Duration {
        // The parser bounds the value to 1..=MAX_TIMEOUT_MS; rongta-usb
        // additionally saturates the conversion to Win32 milliseconds.
        Duration::from_millis(self.timeout.clamp(1, MAX_TIMEOUT_MS))
    }
}

#[derive(Subcommand)]
enum Command {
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
enum DriverAction {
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
enum SettingsAction {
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
enum PortsAction {
    /// List the printers' ports and queues (the default).
    List,
}

#[derive(Subcommand)]
enum UsbIdsAction {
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
/// The driver-add choice: [`DEFAULT_DRIVER_ADD`] with the hidden option
/// applied.
fn driver_add_options(ui_plugin: bool) -> DriverAddOptions {
    DriverAddOptions {
        include_ui_plugin: DEFAULT_DRIVER_ADD.include_ui_plugin || ui_plugin,
    }
}

fn parse_include_id(text: &str) -> Result<(u16, u16), String> {
    rongta_usb::usb_ids::parse_opt_in(text)
}

#[derive(Subcommand)]
enum SerialFlagAction {
    /// Show whether the flag is set.
    Status,
    /// Remove the flag. Unplug and replug the printers afterwards.
    Remove,
}

#[derive(Subcommand)]
enum MonitorAction {
    /// Remove the port monitor registration and its DLL.
    Uninstall,
    /// Show whether a monitor named "RongtaUSB Printer Monitor" is
    /// registered (always exits 0; the vendor's monitor has the same name).
    Status,
}

#[derive(clap::ValueEnum, Clone, Copy)]
enum CutArg {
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

fn main() -> ExitCode {
    // Before anything else: `install` runs elevated.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();
    #[cfg(windows)]
    if let Err(e) = rongta_driver::refuse_wow64() {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let cli = Cli::parse();
    match run(&cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn enumerate_printers() -> Result<Vec<UsbPrinter>, String> {
    enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))
}

/// The printer selected with `--port`/`--id` (or the only one connected).
fn select(cli: &Cli) -> Result<UsbPrinter, String> {
    let mut printers = enumerate_printers()?;
    let index = select_index(&printers, cli.selector()?)?;
    Ok(printers.swap_remove(index))
}

/// An [`App`] with the selected printer, for one device operation.
fn device_app(cli: &Cli) -> Result<(App, UsbBackend), String> {
    let printers = enumerate_printers()?;
    let index = select_index(&printers, cli.selector()?)?;
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    app.printers = printers;
    // Set directly: the per-port settings are not needed here.
    app.selected = Some(index);
    Ok((app, UsbBackend))
}

/// Send `data` to the selected printer.
fn send(cli: &Cli, data: &[u8]) -> Result<(), String> {
    let (mut app, mut backend) = device_app(cli)?;
    app.write(&mut backend, data)
}

fn run(cli: &Cli) -> Result<(), String> {
    match &cli.command {
        Command::List => {
            let printers = enumerate_printers()?;
            if printers.is_empty() {
                println!("no USB printer found");
            }
            // The Windows queues as Windows has them now, matched to each
            // printer by its USB port (a renamed queue shows its new name).
            let queues = list_queue_infos().unwrap_or_else(|e| {
                eprintln!("warning: cannot read the Windows print queues: {e}");
                Vec::new()
            });
            for (i, p) in printers.iter().enumerate() {
                println!("{}", list_line(p, &queues));
                if let Some(other) = select::case_collision(&printers, i) {
                    println!(
                        "  warning: This port name differs from {} only in letter case. \
                         Use the exact case with --port. The install command skips both printers.",
                        other.port_name
                    );
                }
            }
            Ok(())
        }
        Command::Info => {
            let p = select(cli)?;
            print_info(&p);
            Ok(())
        }
        Command::Status => {
            let (mut app, mut backend) = device_app(cli)?;
            match app.query_status(&mut backend) {
                Ok(report) => {
                    println!("{}", report.summary());
                    println!("{report:#?}");
                    Ok(())
                }
                Err(e) => {
                    if let Some(raw) = app.status_raw {
                        let answers: Vec<String> = raw
                            .iter()
                            .map(|b| b.map_or_else(|| "--".to_string(), |b| format!("{b:02X}")))
                            .collect();
                        eprintln!("valid answers (registers 1-4): {}", answers.join(" "));
                    }
                    Err(format!("cannot read the printer status: {e}"))
                }
            }
        }
        Command::Test => {
            let mut esc = EscPos::new();
            esc.init()
                .align(rongta_escpos::Align::Center)
                .bold(true)
                .size(2, 2)
                .line("RONGTA")
                .size(1, 1)
                .bold(false)
                .line("Printer test")
                .line("========================")
                .align(rongta_escpos::Align::Left)
                .line("1234567890 ABCDEFGHIJ")
                .line("ESC/POS test page")
                .feed(2)
                .cut(CutMode::Partial);
            send(cli, esc.as_bytes())
        }
        Command::Init => {
            let mut esc = EscPos::new();
            esc.init();
            send(cli, esc.as_bytes())
        }
        Command::Cut { feed, mode } => {
            let mut esc = EscPos::new();
            esc.feed(*feed).cut((*mode).into());
            send(cli, esc.as_bytes())
        }
        Command::Send { hex, text } => {
            let data = match (hex, text) {
                (Some(hex), _) => rongta_app::parse_hex(hex)?,
                (None, Some(text)) => text.as_bytes().to_vec(),
                (None, None) => return Err("give --hex or --text".into()),
            };
            if data.is_empty() {
                return Err("nothing to send".into());
            }
            send(cli, &data)
        }
        Command::Id => {
            let p = select(cli)?;
            println!(
                "manufacturer: {}\nmodel: {}\nserial: {}\nvid/pid: {:04X}:{:04X}\npath: {}\nport: {}",
                p.manufacturer.as_deref().unwrap_or("?"),
                p.model.as_deref().unwrap_or("?"),
                p.serial.as_deref().unwrap_or("?"),
                p.vid,
                p.pid,
                p.path,
                p.port_name
            );
            Ok(())
        }
        Command::Monitor { action } => monitor_command(action),
        Command::Ports { action } => match action {
            None | Some(PortsAction::List) => ports_command(),
        },
        Command::Gui { demo } => launch_gui(*demo),
        Command::Install {
            include_id,
            ui_plugin,
            check_only,
        } => {
            if *check_only {
                check_only_command(include_id, driver_add_options(*ui_plugin))
            } else {
                install_command(include_id, driver_add_options(*ui_plugin))
            }
        }
        Command::UsbIds { action } => usb_ids_command(action.as_ref()),
        Command::Identify { queue } => identify_command(queue),
        Command::SerialFlag { action } => serial_flag_command(action),
        Command::Uninstall { monitor } => uninstall_command(*monitor),
        Command::Queues => queues_command(),
        Command::QueueSettings {
            queue,
            set,
            all_users,
        } => queue_settings_command(queue, set, *all_users),
        Command::Settings { action } => settings_command(cli, action),
        Command::Driver { action } => driver_command(action),
    }
}

/// List connected printers and their Windows queues using USB enumeration
/// and the spooler's queue list.
fn ports_command() -> Result<(), String> {
    let printers = enumerate_printers()?;
    // Without the queue list the printers are still listed, then the error
    // says the queue column is incomplete.
    let (queues, queue_error) = match list_queue_infos() {
        Ok(queues) => (queues, None),
        Err(e) => (Vec::new(), Some(format!("cannot list the print queues: {e}"))),
    };
    for line in ports_lines(&printers, &queues) {
        println!("{line}");
    }
    queue_error.map_or(Ok(()), Err)
}

/// The lines of `ports`: one per printer, its port name (as `--port` takes
/// it), the USB port Windows gave it and the Windows queues printing to
/// that USB port (found by port, never by name). This list groups port
/// names without regard to case, while `--port` requires an exact match.
fn ports_lines(
    printers: &[rongta_usb::UsbPrinter],
    queues: &[rongta_driver::queues::QueueInfo],
) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    for p in printers {
        if !seen.insert(p.port_name.to_ascii_lowercase()) {
            continue;
        }
        let names: Vec<&str> = rongta_driver::queues::queues_of_printer(queues, p)
            .into_iter()
            .map(|q| q.name.as_str())
            .collect();
        lines.push(format!(
            "{}  {}  {}",
            p.port_name,
            p.usb_port.as_deref().unwrap_or("(no USB port yet)"),
            if names.is_empty() {
                "(no Windows queue)".to_string()
            } else {
                names.join(", ")
            }
        ));
    }
    if lines.is_empty() {
        lines.push("no printers connected".to_string());
    }
    lines
}

fn driver_command(action: &DriverAction) -> Result<(), String> {
    match action {
        DriverAction::Gpd { paper, dpi, file } => {
            let variant = rongta_driver::DRIVER_VARIANTS
                .iter()
                .find(|v| v.paper_width_mm == *paper && v.dpi == *dpi)
                .ok_or_else(|| {
                    format!("no driver variant for {paper} mm at {dpi} dpi (see `driver models`)")
                })?;
            let gpd = rongta_driver::generate_gpd(&rongta_driver::GpdConfig::for_variant(variant));
            match file {
                Some(path) => {
                    std::fs::write(path, gpd).map_err(|e| format!("cannot write {path}: {e}"))?;
                    println!("wrote {path}");
                }
                None => print!("{gpd}"),
            }
            Ok(())
        }
        DriverAction::Models => {
            for model in rongta_driver::MODELS {
                println!(
                    "{:<10} {:>3} mm  {} dpi",
                    model.name, model.paper_width_mm, model.dpi
                );
            }
            println!();
            for variant in rongta_driver::DRIVER_VARIANTS {
                println!(
                    "{:<32} {:>3} mm  {} dpi  {} dots",
                    variant.name, variant.paper_width_mm, variant.dpi, variant.max_dots
                );
            }
            Ok(())
        }
    }
}

/// Start the separate GUI executable.
///
/// Only a copy next to this binary or (on Windows) in the install folder is
/// started; on Windows a bare program name is never resolved through the
/// search path.
fn launch_gui(demo: bool) -> Result<(), String> {
    let exe_name = if cfg!(windows) {
        "wrongta-gui.exe"
    } else {
        "wrongta-gui"
    };
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    {
        dirs.push(dir);
    }
    #[cfg(windows)]
    if let Ok(dir) = rongta_driver::install::install_dir() {
        dirs.push(dir);
    }
    let found = dirs
        .iter()
        .map(|dir| dir.join(exe_name))
        .find(|path| path.is_file());
    let candidate = match found {
        Some(path) => path,
        None if cfg!(windows) => {
            return Err(format!(
                "{exe_name} was not found next to wrongta-tool or in the install folder"
            ))
        }
        None => std::path::PathBuf::from(exe_name),
    };
    let mut command = std::process::Command::new(&candidate);
    if demo {
        command.arg("--demo");
    }
    command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", candidate.display()))?;
    Ok(())
}

/// Build an [`App`] for the settings commands.
///
/// Load the user's INI profile for the selected printer or the default
/// profile when no printer is connected. With several printers connected,
/// the caller must select one with `--port` or `--id`.
fn settings_app(cli: &Cli) -> Result<(App, UsbBackend), String> {
    let selector = cli.selector()?;
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    let mut backend = UsbBackend;
    if let Err(e) = app.refresh(&mut backend) {
        if selector.is_explicit() {
            return Err(e);
        }
        eprintln!("warning: {e}; using the default profile");
    }
    if selector.is_explicit() || !app.printers.is_empty() {
        let index = select_index(&app.printers, selector)?;
        app.select(index);
    }
    for warning in &app.load_warnings {
        eprintln!("warning: {warning}");
    }
    // The settings are this user's profile only: the legacy store
    // HKLM\SOFTWARE\wrongta\Ports is neither read nor written.
    Ok((app, backend))
}

/// Store the current settings in the user's profile: the selected port's
/// INI file, or the default profile without a printer. Returns the port.
fn save_local(app: &mut App) -> Result<Option<String>, String> {
    match app.selected_printer().map(|p| p.port_name.clone()) {
        Some(port) => {
            app.save_settings()?;
            println!("saved settings to {}", app.settings_path(&port).display());
            Ok(Some(port))
        }
        None => {
            app.save_default_settings()?;
            println!(
                "saved the default profile to {}",
                app.default_profile_path().display()
            );
            Ok(None)
        }
    }
}

/// Store the settings in the user's profile (see [`save_local`]).
fn persist(app: &mut App) -> Result<(), String> {
    save_local(app).map(|_| ())
}

fn print_settings(app: &App) {
    for section in Section::ALL {
        println!("[{}]", section.key());
        for def in rongta_settings::defs_in(section) {
            println!("  {:<28} {}", def.id, app.settings.display(def.id));
        }
    }
}

fn set_one(
    app: &mut App,
    id: &str,
    value: &str,
    apply: bool,
    send: impl FnOnce(&mut App, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    use rongta_settings::{Apply, ConfigGroup};

    let parsed = rongta_settings::parse_value(id, value)?;
    let def = rongta_settings::def(id).ok_or_else(|| format!("unknown setting {id}"))?;
    let queue = def.in_queue();
    if queue && (!apply || def.action) {
        let scope = match def.queue_store() {
            Some(rongta_settings::QueueStore::PrinterProperty) => " --all-users",
            _ => "",
        };
        return Err(format!(
            "The Windows queue keeps this setting. To change it, run \
             `wrongta-tool queue-settings <queue> --set {id}=OPTION{scope}`. \
             The command without --set lists the options."
        ));
    }
    if apply {
        match def.apply {
            Apply::Config => {
                let group = ConfigGroup::ALL
                    .into_iter()
                    .find(|group| group.ids().contains(&id))
                    .ok_or_else(|| format!("No configuration group is defined for {id}."))?;
                let label = group.label();
                return Err(format!(
                    "Only the GUI sends settings for the {label} group because it shows the exact \
                     bytes and a warning before sending anything. Check all values in the group \
                     first, then use the GUI's \"Apply {label}\" button."
                ));
            }
            Apply::Unsupported => return Err(format!("The RP332 does not support {id}.")),
            Apply::Stored => {
                return Err(format!("The profile stores {id} without a printer command."));
            }
            Apply::Composite => {
                return Err(format!("The mode settings contain no command for {id}."));
            }
            Apply::EscPos if def.action => {
                return Err(format!("{id} triggers a physical action that --apply cannot send."));
            }
            Apply::EscPos => {}
        }
        app.require_printer()?;
    }
    app.set_setting(id, parsed)?;
    let mut data = Vec::new();
    if apply {
        let command = rongta_settings::escpos_command(id, app.settings.get_u32(id), &app.settings)
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| format!("No printer command is available for this value of {id}."))?;
        data = app.settings.to_escpos();
        if queue {
            data.extend_from_slice(&command);
        }
    }
    if !queue {
        save_local(app)?;
    }
    println!("{}", app.setting_label(id));
    if apply {
        send(app, &data)?;
        if queue {
            println!(
                "The tool sent the profile's mode settings and {id} to the printer. \
                 The Windows queue stores {id}, so this command did not save it."
            );
        } else {
            println!("The tool sent the profile's mode settings, including {id}, to the printer.");
        }
    }
    Ok(())
}

fn settings_command(cli: &Cli, action: &SettingsAction) -> Result<(), String> {
    let (mut app, mut backend) = settings_app(cli)?;
    match action {
        SettingsAction::List => {
            print_settings(&app);
            Ok(())
        }
        SettingsAction::Apply => {
            let port = app.require_printer()?.port_name.clone();
            app.apply_settings(&mut backend)?;
            println!("The tool sent the profile's mode settings to {port}.");
            Ok(())
        }
        SettingsAction::Save => persist(&mut app),
        SettingsAction::Load => {
            let port = app.require_printer()?.port_name.clone();
            if let Some(profile) = app.load_profile(&port) {
                println!("profile: {}", profile.path.display());
            } else {
                println!(
                    "profile: none saved for {port} (using {})",
                    app.default_profile_path().display()
                );
            }
            print_settings(&app);
            Ok(())
        }
        SettingsAction::Export { file } => {
            std::fs::write(file, app.settings.to_ini())
                .map_err(|e| format!("cannot write {file}: {e}"))?;
            println!("wrote {file}");
            Ok(())
        }
        SettingsAction::Import { file } => {
            let text =
                std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
            let (settings, notes) = rongta_settings::PrinterSettings::from_ini_with_notes(&text)
                .map_err(|e| format!("cannot import {file}: {e}"))?;
            for note in notes {
                eprintln!("warning: {note}");
            }
            app.settings = settings;
            app.dirty = true;
            println!("imported {file}");
            persist(&mut app)
        }
        SettingsAction::Set {
            setting: id,
            value,
            apply,
        } => set_one(&mut app, id, value, *apply, |app, data| {
            app.write(&mut backend, data)
        }),
        SettingsAction::Reset => {
            app.reset_settings();
            println!("settings reset to defaults");
            persist(&mut app)
        }
    }
}

#[cfg(windows)]
fn install_command(include_ids: &[(u16, u16)], options: DriverAddOptions) -> Result<(), String> {
    use rongta_driver::serials::{check_serials, explain};
    use rongta_driver::usbflags;
    if !include_ids.is_empty() {
        let mut ids = rongta_driver::usb_opt_in::opted_in_ids();
        for id in include_ids {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        rongta_driver::usb_opt_in::set_opted_in_ids(&ids)?;
    }
    let mut printers = enumerate_printers()?;
    // Skip every printer in a group whose port names collide when case is ignored.
    let colliding: Vec<String> = (0..printers.len())
        .filter(|&i| select::case_collision(&printers, i).is_some())
        .map(|i| printers[i].port_name.clone())
        .collect();
    printers.retain(|p| !colliding.contains(&p.port_name));
    // Queues only for Rongta's own model and the IDs an administrator
    // allowed (usb-ids). The serial flag stays limited to Rongta's own.
    let opted_in = rongta_usb::opted_in_usb_ids();
    for p in printers
        .iter()
        .filter(|p| !rongta_usb::usb_ids::is_handled(p.vid, p.pid, &opted_in))
    {
        println!(
            "skipped {:04X}:{:04X} at {}: not Rongta's own model, allow it with \
             wrongta-tool usb-ids add {:04X}:{:04X} if it is a known receipt printer",
            p.vid, p.pid, p.instance, p.vid, p.pid
        );
    }
    printers.retain(|p| rongta_usb::usb_ids::is_handled(p.vid, p.pid, &opted_in));

    // Printers Windows cannot tell apart by serial number: their queues
    // follow the USB sockets. Explain, ask, and change the Windows flag
    // only on yes.
    let checks = check_serials(&printers);
    for check in &checks {
        print!("{}", explain(check));
        let Some(revision) = check.revision else {
            println!("The USB revision of these printers is unknown or differs, so the flag is not offered.");
            continue;
        };
        let set = usbflags::ignore_serial_is_set(check.vid, check.pid, revision)
            .map_err(|e| format!("cannot read the USB flags: {e}"))?;
        if set {
            println!(
                "IgnoreHWSerNum is already set for {:04X}:{:04X}. If Windows still shows the old \
                 instances, unplug and replug the printers.",
                check.vid, check.pid
            );
        } else if confirm(&format!(
            "Queues for these printers will belong to USB sockets. Existing queues for this model \
             may stay on a port without a printer. The next run of `install` will offer to move \
             them to compatible printers without queues. Set IgnoreHWSerNum for USB ID \
             {:04X}:{:04X} only? [y/N] ",
            check.vid, check.pid
        )) {
            usbflags::set_ignore_serial(check.vid, check.pid, revision)
                .map_err(|e| format!("cannot set IgnoreHWSerNum: {e}"))?;
            println!(
                "IgnoreHWSerNum set for {:04X}:{:04X}. Unplug and replug these printers (or \
                 restart Windows), then run install again. Nothing else was installed.",
                check.vid, check.pid
            );
            return Ok(());
        } else {
            println!("Left unchanged. The queues will follow the USB sockets.");
        }
    }

    if interactive() && !printers.is_empty() {
        if let Err(e) = offer_local_queue_moves(&printers) {
            eprintln!("Warning: Windows could not determine which queues to offer ({e}).");
        }
    }

    let report = rongta_driver::install::install_all_with(&printers, options);
    print!("{}", report.summary());
    // With socket-bound queues, let the user check which printer each
    // queue reaches. Every print is asked for first.
    if !checks.is_empty() {
        let queues = rongta_app::spooler::local_queues().unwrap_or_else(|e| {
            eprintln!("Warning: Windows could not list the queues for identification ({e}).");
            Vec::new()
        });
        for printer in printers.iter().filter(|p| {
            checks
                .iter()
                .any(|c| c.vid == p.vid && c.pid == p.pid)
        }) {
            let Some(usb_port) = printer.usb_port.as_deref() else {
                continue;
            };
            for (queue, ports, _) in &queues {
                if ports.split(',').any(|p| p.trim().eq_ignore_ascii_case(usb_port)) {
                    identify_queue(queue, usb_port, printer)?;
                }
            }
        }
    }
    if !colliding.is_empty() {
        return Err(format!(
            "no queue was created for {}: their port names differ only in letter case",
            colliding.join(", ")
        ));
    }
    if report.ok() {
        Ok(())
    } else {
        Err("installation finished with errors".into())
    }
}

/// `install --check-only`: the installer's checks, read-only.
#[cfg(windows)]
fn check_only_command(include_ids: &[(u16, u16)], options: DriverAddOptions) -> Result<(), String> {
    if !include_ids.is_empty() {
        println!(
            "CHECK include-id: SKIPPED --check-only stores no USB IDs; the allowed IDs come from \
             usb-ids"
        );
    }
    let printers = enumerate_printers()?;
    let (report, passed) = rongta_driver::install::check_only(&printers, options);
    print!("{report}");
    if passed {
        Ok(())
    } else {
        Err("the checks found failures; nothing was changed".into())
    }
}

#[cfg(not(windows))]
fn check_only_command(_include_ids: &[(u16, u16)], _options: DriverAddOptions) -> Result<(), String> {
    Err("the install checks are only possible on Windows".into())
}

#[cfg(not(windows))]
fn install_command(_include_ids: &[(u16, u16)], _options: DriverAddOptions) -> Result<(), String> {
    Err("installing the Windows printer driver is only possible on Windows".into())
}

#[cfg(not(windows))]
fn identify_command(_queue: &str) -> Result<(), String> {
    Err("printing through a Windows queue is only possible on Windows".into())
}

#[cfg(not(windows))]
fn serial_flag_command(_action: &SerialFlagAction) -> Result<(), String> {
    Err("the USB serial number flag exists only on Windows".into())
}

#[cfg(any(windows, test))]
use rongta_driver::queues::QueueInfo;

#[cfg(windows)]
fn offer_local_queue_moves(printers: &[UsbPrinter]) -> Result<(), String> {
    use rongta_driver::install::{
        list_local_queues_with_drivers, list_unmatched_usb_queues, spooler_lists_usb_port,
    };

    let unmatched = list_unmatched_usb_queues()?;
    if !unmatched.is_empty() {
        offer_queue_moves(
            printers,
            &unmatched,
            &mut list_local_queues_with_drivers()?,
            spooler_lists_usb_port,
            confirm,
            move_confirmed_queue,
        );
    }
    Ok(())
}

#[cfg(any(windows, test))]
fn offer_queue_moves(
    printers: &[UsbPrinter],
    unmatched: &[QueueInfo],
    queues: &mut [(QueueInfo, String)],
    mut lists_port: impl FnMut(&str) -> Result<bool, String>,
    mut ask: impl FnMut(&str) -> bool,
    mut move_queue: impl FnMut(&str, &str, &UsbPrinter) -> Result<(), String>,
) {
    let mut failed = std::collections::HashSet::new();
    for printer in printers {
        let Some(port) = printer.usb_port.as_deref() else {
            continue;
        };
        if queues.iter().any(|(q, _)| q.uses_port(port)) {
            continue;
        }
        let listed = match lists_port(port) {
            Ok(listed) => listed,
            Err(e) => {
                eprintln!("Warning: {e}");
                continue;
            }
        };
        for (queue, driver) in queues.iter_mut() {
            if failed.contains(&queue.name)
                || !unmatched.contains(queue)
                || rongta_driver::queues::check_queue_move(
                    queue,
                    driver,
                    &queue.ports,
                    printer,
                    listed,
                )
                .is_err()
            {
                continue;
            }
            let identity = match printer.serial.as_deref() {
                Some(s) if !printer.serial_conflict && !s.trim().is_empty() => {
                    format!("serial number {s:?}")
                }
                _ => format!("instance {:?}", printer.instance),
            };
            if ask(&format!(
                "Windows could not match queue {:?} on {} to a connected printer. \
                 Answer no if its own printer is only switched off or unplugged. \
                 After the move, jobs waiting in the queue will print on the new printer. \
                 Move this queue to {port} for the printer with {identity}? [y/N] ",
                queue.name, queue.ports
            )) {
                match move_queue(&queue.name, &queue.ports, printer) {
                    Ok(()) => queue.ports = port.to_owned(),
                    Err(e) => {
                        failed.insert(queue.name.clone());
                        eprintln!("Warning: The queue move failed. {e}");
                    }
                }
                break;
            }
        }
    }
}

#[cfg(windows)]
fn move_confirmed_queue(name: &str, expected: &str, printer: &UsbPrinter) -> Result<(), String> {
    use rongta_driver::install::{
        list_local_queues_with_drivers, list_unmatched_usb_queues, move_queue_to_usb_port,
    };

    // A printer can be reconnected while the prompt is open.
    let port = printer
        .usb_port
        .as_deref()
        .ok_or("The printer has no USB port.")?;
    if !enumerate_printers()?.contains(printer)
        || !list_unmatched_usb_queues()?.iter().any(|q| q.name == name && q.ports == expected)
        || list_local_queues_with_drivers()?.iter().any(|(q, _)| q.uses_port(port))
    {
        return Err("The printer or queue assignment changed. Run `install` again.".into());
    }
    move_queue_to_usb_port(name, expected, printer)
}

#[cfg(windows)]
fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

#[cfg(any(windows, test))]
fn read_confirmation(mut input: impl std::io::BufRead) -> bool {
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
fn confirm(question: &str) -> bool {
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

/// Offer, and on yes print, the identification receipt for `queue`.
#[cfg(windows)]
fn identify_queue(queue: &str, usb_port: &str, printer: &UsbPrinter) -> Result<(), String> {
    if !confirm(&format!(
        "Print a \"which printer is this?\" receipt through queue {queue} (port {usb_port})? [y/N] "
    )) {
        println!("Not printed.");
        return Ok(());
    }
    let data = rongta_driver::serials::identify_receipt(queue, usb_port, printer);
    rongta_driver::install::print_raw(queue, "Which printer is this?", &data)?;
    println!("Sent to {queue}. The printer that prints it is the one this queue reaches.");
    Ok(())
}

#[cfg(windows)]
fn identify_command(queue: &str) -> Result<(), String> {
    let queues = rongta_app::spooler::local_queues()
        .map_err(|e| format!("cannot list the print queues: {e}"))?;
    let (name, ports, _) = queues
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case(queue))
        .ok_or_else(|| format!("no local print queue named {queue}"))?;
    let printers = enumerate_printers()?;
    let found = ports.split(',').map(str::trim).find_map(|port| {
        printers
            .iter()
            .find(|p| p.usb_port.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(port)))
            .map(|p| (port, p))
    });
    let Some((usb_port, printer)) = found else {
        return Err(format!(
            "no connected printer is on the port of {name} ({ports})"
        ));
    };
    identify_queue(name, usb_port, printer)
}

#[cfg(windows)]
fn serial_flag_command(action: &SerialFlagAction) -> Result<(), String> {
    use rongta_driver::usbflags;
    // Read from the registry, so no printer has to be connected.
    let models = usbflags::flag_keys().map_err(|e| format!("cannot read the USB flags: {e}"))?;
    if models.is_empty() {
        println!("IgnoreHWSerNum is not set for any RP332 model");
        return Ok(());
    }
    for (vid, pid, rev) in models {
        let id = format!("{vid:04X}:{pid:04X} revision {rev:04X}");
        match action {
            SerialFlagAction::Status => {
                let set = usbflags::ignore_serial_is_set(vid, pid, rev)
                    .map_err(|e| format!("cannot read the USB flags: {e}"))?;
                let state = if set { "set" } else { "not set" };
                println!("IgnoreHWSerNum for {id}: {state}");
            }
            SerialFlagAction::Remove => {
                let removed = usbflags::remove_ignore_serial(vid, pid, rev)
                    .map_err(|e| format!("cannot remove IgnoreHWSerNum: {e}"))?;
                if removed {
                    println!(
                        "IgnoreHWSerNum removed for {id}. Unplug and replug the printers (or \
                         restart Windows), then run install again."
                    );
                } else {
                    println!("IgnoreHWSerNum was not set for {id}");
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn usb_ids_command(action: Option<&UsbIdsAction>) -> Result<(), String> {
    use rongta_driver::usb_opt_in::{opted_in_ids, set_opted_in_ids};
    use rongta_usb::usb_ids::{format_usb_id, RONGTA_USB_PRINTER_IDS};
    let mut ids = opted_in_ids();
    match action {
        None | Some(UsbIdsAction::List) => {
            for &id in RONGTA_USB_PRINTER_IDS {
                println!("{}  Rongta, always handled", format_usb_id(id));
            }
            for &id in &ids {
                println!("{}  allowed by an administrator", format_usb_id(id));
            }
            return Ok(());
        }
        Some(UsbIdsAction::Add { usb_id }) => {
            if !ids.contains(usb_id) {
                ids.push(*usb_id);
            }
        }
        Some(UsbIdsAction::Remove { usb_id }) => ids.retain(|x| x != usb_id),
    }
    set_opted_in_ids(&ids)?;
    let shown: Vec<String> = ids.iter().map(|&id| format_usb_id(id)).collect();
    println!(
        "allowed USB IDs: {}",
        if shown.is_empty() { "none".to_string() } else { shown.join(" ") }
    );
    Ok(())
}

#[cfg(not(windows))]
fn usb_ids_command(_action: Option<&UsbIdsAction>) -> Result<(), String> {
    Err("the USB ID list is only stored on Windows".into())
}

#[cfg(windows)]
fn uninstall_command(monitor: bool) -> Result<(), String> {
    for queue in rongta_driver::install::remove_all_queues()? {
        println!("removed queue {queue}");
    }
    if monitor {
        print_monitor_removal(rongta_driver::install::remove_monitor()?);
    }
    // Uninstall never changes the USB flag by itself. Say when it is set.
    match rongta_driver::usbflags::flag_keys() {
        Ok(models) => {
            for (vid, pid, rev) in models {
                if rongta_driver::usbflags::ignore_serial_is_set(vid, pid, rev).unwrap_or(false) {
                    println!(
                        "Windows still ignores the serial number of USB ID {vid:04X}:{pid:04X} \
                         (IgnoreHWSerNum, revision {rev:04X}). Remove it with \
                         `wrongta-tool serial-flag remove` (elevated), then unplug and replug \
                         the printers."
                    );
                }
            }
        }
        Err(e) => eprintln!("warning: cannot read the USB flags: {e}"),
    }
    Ok(())
}

#[cfg(windows)]
fn print_monitor_removal(removal: rongta_driver::install::MonitorRemoval) {
    use rongta_driver::install::{FileRemoval, MONITOR_DLL, MONITOR_NAME};
    if removal.was_registered {
        println!("removed the {MONITOR_NAME} registration");
    } else {
        println!("{MONITOR_NAME} was not registered");
    }
    match removal.dll {
        FileRemoval::Deleted => println!("deleted {MONITOR_DLL}"),
        FileRemoval::NotPresent => {}
        FileRemoval::ScheduledForReboot => {
            println!("{MONITOR_DLL} is in use and will be deleted at the next reboot")
        }
    }
}

#[cfg(not(windows))]
fn uninstall_command(_monitor: bool) -> Result<(), String> {
    Err("removing the Windows printer driver is only possible on Windows".into())
}

#[cfg(windows)]
fn list_queue_infos() -> Result<Vec<rongta_driver::queues::QueueInfo>, String> {
    rongta_driver::install::list_queue_infos()
}

#[cfg(not(windows))]
fn list_queue_infos() -> Result<Vec<rongta_driver::queues::QueueInfo>, String> {
    Ok(Vec::new())
}

/// One line of `list`: the printer's Windows queues (found by its USB port,
/// never by name), its USB port, serial number, USB IDs and the `--id` that
/// selects it.
fn list_line(p: &rongta_usb::UsbPrinter, queues: &[rongta_driver::queues::QueueInfo]) -> String {
    let names: Vec<&str> = rongta_driver::queues::queues_of_printer(queues, p)
        .into_iter()
        .map(|q| q.name.as_str())
        .collect();
    format!(
        "{:<32} {:<8} serial {:<20} {:04X}:{:04X}  --id {}{}",
        if names.is_empty() {
            "(no Windows queue)".to_string()
        } else {
            names.join(", ")
        },
        p.usb_port.as_deref().unwrap_or("-"),
        p.serial.as_deref().unwrap_or("-"),
        p.vid,
        p.pid,
        p.id,
        if p.serial_conflict {
            "  [serial shared with another printer]"
        } else {
            ""
        }
    )
}

#[cfg(windows)]
fn queues_command() -> Result<(), String> {
    let queues = rongta_driver::install::list_queues()?;
    if queues.is_empty() {
        println!("no Rongta print queues installed");
    }
    for queue in queues {
        println!("{queue}");
    }
    Ok(())
}

#[cfg(not(windows))]
fn queues_command() -> Result<(), String> {
    Err("listing Windows print queues is only possible on Windows".into())
}

/// The `SETTING=OPTION` pairs of `queue-settings --set`, split into print
/// ticket settings and printer properties. Queue settings only, each once.
/// The printer properties (cash drawer, panel buttons) take V0 or V1 and
/// are the queue's for every user, so they need `all_users`.
#[cfg_attr(not(windows), allow(dead_code))]
struct QueueSets<'a> {
    ticket: Vec<(&'a str, &'a str)>,
    props: Vec<(&'a str, &'a str)>,
}

fn parse_queue_sets(sets: &[String], all_users: bool) -> Result<QueueSets<'_>, String> {
    let mut out = QueueSets {
        ticket: Vec::new(),
        props: Vec::new(),
    };
    let mut seen: Vec<&str> = Vec::new();
    for s in sets {
        let (id, option) = s
            .split_once('=')
            .ok_or_else(|| format!("--set {s}: expected SETTING=OPTION"))?;
        let (id, option) = (id.trim(), option.trim());
        let store = rongta_settings::def(id).and_then(rongta_settings::SettingDef::queue_store);
        if option.is_empty() {
            return Err(format!("--set {s}: no option"));
        }
        if seen.contains(&id) {
            return Err(format!("--set {s}: {id} is set twice"));
        }
        seen.push(id);
        match store {
            Some(rongta_settings::QueueStore::PrintTicket) => out.ticket.push((id, option)),
            Some(rongta_settings::QueueStore::PrinterProperty) => {
                if !all_users {
                    return Err(format!(
                        "--set {s}: {id} is a printer property of the queue for every user: add --all-users and run elevated"
                    ));
                }
                rongta_app::printer_props::plan_changes(&[(id, option)])
                    .map_err(|e| format!("--set {s}: {e}"))?;
                out.props.push((id, option));
            }
            None => return Err(format!("--set {s}: {id} is not a queue setting")),
        }
    }
    Ok(out)
}

#[cfg(windows)]
fn queue_settings_command(queue: &str, sets: &[String], all_users: bool) -> Result<(), String> {
    use rongta_app::{printer_props, queue};
    let wanted = parse_queue_sets(sets, all_users)?;
    // Only queues of wrongta's own drivers, by exact name.
    if !rongta_driver::install::list_queues()?
        .iter()
        .any(|q| q == queue)
    {
        return Err(format!(
            "{queue} is not a Rongta print queue (see `wrongta-tool queues`)"
        ));
    }
    let scope = if all_users {
        queue::Scope::AllUsers
    } else {
        queue::Scope::CurrentUser
    };
    if wanted.ticket.is_empty() && wanted.props.is_empty() {
        print_queue_settings(&queue::read_scope(queue, scope)?, scope);
        print_printer_props(printer_props::read(queue));
        return Ok(());
    }
    let mut not_taken = 0;
    if !wanted.ticket.is_empty() {
        let report = queue::write(queue, scope, &wanted.ticket)?;
        print_queue_settings(&report.after, scope);
        print_write_notes(&report.also_changed, &report.not_taken);
        not_taken += report.not_taken.len();
    }
    if !wanted.props.is_empty() {
        let report = printer_props::write(queue, &wanted.props)?;
        print_printer_props(Ok(report.after.clone()));
        print_write_notes(&report.also_changed, &report.not_taken);
        not_taken += report.not_taken.len();
    }
    if not_taken == 0 {
        Ok(())
    } else {
        Err("some settings did not take".into())
    }
}

#[cfg(windows)]
fn print_write_notes(also_changed: &[(String, String, String)], not_taken: &[(String, String, String)]) {
    for (id, was, now) in also_changed {
        eprintln!("note: Windows also changed {id} from {was} to {now}");
    }
    for (id, want, got) in not_taken {
        eprintln!("warning: {id} did not take: asked {want}, the queue has {got}");
    }
}

#[cfg(windows)]
fn print_printer_props(props: Result<rongta_app::printer_props::PrinterProps, String>) {
    use rongta_app::printer_props::{defs, value_label};
    println!("printer properties (the queue's, for every user):");
    match props {
        Ok(props) => {
            for def in defs() {
                match props.value(def.id) {
                    Some(v) => println!("  {:<13} {}: {} ({v})", def.id, def.label, value_label(v)),
                    None => println!("  {:<13} {}: (not offered by this queue)", def.id, def.label),
                }
                println!("      options: V0=Off, V1=On (change with --all-users, elevated)");
            }
        }
        Err(e) => println!("  could not read them: {e}"),
    }
}

#[cfg(windows)]
fn print_queue_settings(state: &rongta_app::queue::QueueSettings, scope: rongta_app::queue::Scope) {
    println!("print ticket settings ({}):", queue_source(scope, state.level));
    for feature in &state.features {
        let selected = state.selected(feature.id).unwrap_or("(not in the ticket)");
        println!(
            "  {:<13} {}: {} ({})",
            feature.id,
            feature.label,
            feature.option_label(selected),
            selected
        );
        let options: Vec<String> = feature
            .options
            .iter()
            .map(|o| format!("{}={}", o.name, o.label))
            .collect();
        println!("      options: {}", options.join(", "));
    }
}

/// Whose settings a `queue-settings` listing shows: the scope asked for and
/// the `GetPrinter` level the devmode came from.
#[cfg_attr(not(windows), allow(dead_code))]
fn queue_source(scope: rongta_app::queue::Scope, level: u32) -> &'static str {
    use rongta_app::queue::Scope;
    match (scope, level) {
        (Scope::CurrentUser, 9) => "your own settings",
        (Scope::CurrentUser, 8) => {
            "you have no settings of your own: the queue's default for every user"
        }
        (Scope::CurrentUser, _) => "you have no settings of your own: the queue's settings",
        (Scope::AllUsers, 8) => "the queue's default for every user",
        (Scope::AllUsers, _) => {
            "the queue's default for every user (no global default stored, GetPrinter level 2)"
        }
    }
}

#[cfg(not(windows))]
fn queue_settings_command(_queue: &str, sets: &[String], all_users: bool) -> Result<(), String> {
    parse_queue_sets(sets, all_users)?;
    Err("the Windows settings of a print queue exist only on Windows".into())
}

fn print_info(p: &UsbPrinter) {
    println!("port:          {}", p.port_name);
    println!("identity:      {}", p.id);
    println!("vid/pid:       {:04X}:{:04X}", p.vid, p.pid);
    println!(
        "manufacturer:  {}",
        p.manufacturer.as_deref().unwrap_or("?")
    );
    println!("model:         {}", p.model.as_deref().unwrap_or("?"));
    println!("serial:        {}", p.serial.as_deref().unwrap_or("?"));
    if p.serial_conflict {
        println!("               (shared with another printer; addressed by USB instance)");
    }
    println!("usb instance:  {}", p.instance);
    println!("device path:   {}", p.path);
}

/// Port monitor registration, through the shared `rongta-driver` helpers
/// (which refuse to run under WOW64 or on a mismatched architecture).
#[cfg(windows)]
fn monitor_command(action: &MonitorAction) -> Result<(), String> {
    use rongta_driver::install::{
        check_architecture, monitor_registered, registered_monitor_dll, remove_monitor,
        MONITOR_DLL, MONITOR_NAME,
    };
    match action {
        MonitorAction::Uninstall => {
            print_monitor_removal(remove_monitor()?);
            Ok(())
        }
        MonitorAction::Status => {
            let registered = monitor_registered()
                .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
            if registered {
                println!("{MONITOR_NAME} is registered");
            } else if let Some(dll) = registered_monitor_dll()
                .map_err(|e| format!("cannot list the registered port monitors: {e}"))?
            {
                println!(
                    "{MONITOR_NAME} is registered with another DLL (\"{dll}\"), most likely \
                     the vendor's monitor; this project's {MONITOR_DLL} is not registered"
                );
            } else {
                println!("{MONITOR_NAME} is not registered");
            }
            if let Err(e) = check_architecture() {
                eprintln!("warning: {e}");
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
fn monitor_command(_action: &MonitorAction) -> Result<(), String> {
    Err("The monitor command requires Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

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

    #[test]
    fn only_free_ports_and_compatible_unmoved_queues_are_offered() {
        let printer = |port: &str| {
            let mut p = UsbPrinter::new(String::new(), "instance".into(), 0x0fe6, 0x811e, None);
            p.usb_port = Some(port.into());
            p
        };
        let printers = [
            printer("USB001"),
            printer("USB002"),
            printer("USB003"),
            printer("USB004"),
            printer("USB005"),
        ];
        let driver = rongta_driver::DriverVariant::for_model(
            &rongta_driver::models::model_for_printer(&printers[0]),
        ).name;
        let other = rongta_driver::DRIVER_VARIANTS.iter().find(|v| v.name != driver).unwrap();
        let queue = |port: &str| QueueInfo {
            name: format!("test-{port}"),
            ports: port.into(),
            rongta: true,
        };
        let unmatched = [queue("USB010"), queue("USB011")];
        let mut queues = [
            (unmatched[0].clone(), other.name.to_owned()),
            (unmatched[1].clone(), driver.to_owned()),
            (queue("USB012, usb001"), driver.to_owned()),
        ];
        let ports = ["USB001", "USB003", "USB004", "USB005"].map(String::from);
        let mut questions = Vec::new();
        offer_queue_moves(
            &printers,
            &unmatched,
            &mut queues,
            |port| Ok(ports.iter().any(|p| p.eq_ignore_ascii_case(port))),
            |question| {
                questions.push(question.to_owned());
                questions.len() > 1
            },
            |name, expected, p| {
                assert_eq!(name, unmatched[1].name);
                assert_eq!(expected, "USB011");
                assert_eq!(p.usb_port.as_deref(), Some("USB004"));
                Ok(())
            },
        );
        assert_eq!(questions.len(), 2);
        for (question, port) in questions.iter().zip(["USB003", "USB004"]) {
            assert!(question.contains(port));
            assert!(question.contains(&unmatched[1].name));
            assert!(question.contains("instance"));
            assert!(question.contains("switched off or unplugged"));
            assert!(question.contains(
                "After the move, jobs waiting in the queue will print on the new printer."
            ));
            assert!(question.ends_with("[y/N] "));
        }
        assert_eq!(queues[1].0.ports, "USB004");
    }

    #[test]
    fn port_and_move_errors_leave_other_printers_eligible() {
        let printers = ["USB001", "USB002", "USB003"].map(|port| {
            let mut printer = UsbPrinter::new(String::new(), "instance".into(), 0x0fe6, 0x811e, None);
            printer.usb_port = Some(port.into());
            printer
        });
        let model = rongta_driver::models::model_for_printer(&printers[0]);
        let driver = rongta_driver::DriverVariant::for_model(&model).name;
        let unmatched = ["USB010", "USB011"].map(|port| QueueInfo {
            name: format!("test-{port}"),
            ports: port.into(),
            rongta: true,
        });
        let mut queues = unmatched.clone().map(|q| (q, driver.to_owned()));
        let mut attempts = Vec::new();
        offer_queue_moves(
            &printers,
            &unmatched,
            &mut queues,
            |port| match port {
                "USB001" => Err("The spooler is unavailable.".into()),
                _ => Ok(true),
            },
            |_| true,
            |_, source, printer| {
                attempts.push((source.to_owned(), printer.usb_port.clone().unwrap()));
                if source == "USB010" {
                    return Err("The queue assignment changed.".into());
                }
                Ok(())
            },
        );
        assert_eq!(
            attempts,
            [("USB010".into(), "USB002".into()), ("USB011".into(), "USB003".into())]
        );
        assert_eq!(queues[0].0.ports, "USB010");
        assert_eq!(queues[1].0.ports, "USB003");
    }

    #[test]
    fn the_help_banner_names_wrongta() {
        let help = Cli::command().render_help().to_string();
        assert!(help.contains("Wrongta Printer Tool"), "{help}");
    }

    #[test]
    fn queue_settings_require_apply_and_never_write_a_profile() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        let err = set_one(&mut app, "code_page", "16", false, |_, _| unreachable!()).unwrap_err();
        assert!(err.contains("Windows queue"));
        assert!(err.contains("wrongta-tool queue-settings <queue> --set code_page=OPTION"));
        assert!(err.contains("without --set lists the options"));
        assert!(!app.default_profile_path().exists());
        for apply in [false, true] {
            let err = set_one(&mut app, "code_page", "invalid", apply, |_, _| unreachable!()).unwrap_err();
            assert_eq!(err, rongta_settings::parse_value("code_page", "invalid").unwrap_err());
        }
        assert_eq!(
            set_one(&mut app, "code_page", "16", true, |_, _| unreachable!()).unwrap_err(),
            "no printer connected"
        );
        // Actions are never part of what --apply sends.
        for id in ["feed_mm", "cut_mode", "buzzer", "drawer_kick"] {
            assert!(rongta_settings::in_queue(id) && rongta_settings::is_action(id), "{id}");
            let err = set_one(&mut app, id, "1", true, |_, _| unreachable!()).unwrap_err();
            assert!(err.contains("Windows queue"), "{id}: {err}");
        }
        // The two printer properties belong to every user of the queue.
        let err = set_one(&mut app, "panel_buttons", "on", false, |_, _| unreachable!()).unwrap_err();
        assert!(err.contains("--set panel_buttons=OPTION --all-users"), "{err}");
        app.printers.push(UsbPrinter::new(
            "test".into(), "GD100000000000001".into(), 0x0fe6, 0x811e, None,
        ));
        app.selected = Some(0);
        let mut sent = false;
        set_one(&mut app, "code_page", "16", true, |app, data| {
            sent = true;
            let mut expected = app.settings.to_escpos();
            expected.extend_from_slice(&[0x1b, 0x74, 16]);
            assert_eq!(data, expected);
            Ok(())
        }).unwrap();
        assert!(sent);
        assert!(!dir.exists());
    }

    #[test]
    fn local_settings_still_save_and_apply_requires_a_printer_before_saving() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        for (id, value, reason) in [
            ("density", "3", "does not support"),
            ("auto_cut", "on", "without a printer command"),
            ("paper_width", "58", "no printer connected"),
        ] {
            let err = set_one(&mut app, id, value, true, |_, _| unreachable!()).unwrap_err();
            assert!(err.contains(reason), "{err}");
            assert!(!app.dirty);
        }
        for (id, value, label) in [
            ("black_mark", "on", "black mark"),
            ("paper_save_top", "on", "paper save"),
            ("print_width_mode", "80", "print width mode"),
            ("network_dhcp", "on", "Ethernet address"),
            ("network_mac", "02-11-22-33-44-55", "Ethernet MAC address"),
            ("alarm_beep", "on", "sound and light alarm"),
        ] {
            let err = set_one(&mut app, id, value, true, |_, _| unreachable!()).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "Only the GUI sends settings for the {label} group because it shows the exact \
                     bytes and a warning before sending anything. Check all values in the group \
                     first, then use the GUI's \"Apply {label}\" button."
                )
            );
            assert!(!app.dirty);
        }
        assert!(!app.default_profile_path().exists());
        set_one(&mut app, "density", "3", false, |_, _| unreachable!()).unwrap();
        let text = std::fs::read_to_string(app.default_profile_path()).unwrap();
        assert!(text.contains("density=3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_writes_only_the_users_profile() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        persist(&mut app).unwrap();
        // Without a printer the default profile is saved, and nothing else
        // is written (the legacy Ports store is not used at all).
        assert!(app.default_profile_path().is_file());
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_names_a_printer_by_its_renamed_windows_queue() {
        let id = rongta_usb::Ieee1284Id::parse("MFG:RONGTA;MDL:80Series2;SN:GD100000000000001;");
        let mut p = UsbPrinter::new(
            r"\\?\usb#vid_0fe6&pid_811e#gd100000000000001#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
                .into(),
            "GD100000000000001".into(),
            0x0fe6,
            0x811e,
            Some(&id),
        );
        p.usb_port = Some("USB001".into());
        let queue = |name: &str, port: &str| rongta_driver::queues::QueueInfo {
            name: name.into(),
            ports: port.into(),
            rongta: true,
        };
        let line = list_line(&p, &[queue("ReceiptPrinter_2", "USB003"), queue("BackCounter", "USB001")]);
        assert!(line.starts_with("BackCounter "), "{line}");
        assert!(line.contains(" USB001 "), "{line}");
        assert!(line.contains("serial GD100000000000001"), "{line}");
        assert!(!line.contains("RongtaUSB PORT"), "{line}");
        let none = list_line(&p, &[queue("ReceiptPrinter_2", "USB003")]);
        assert!(none.starts_with("(no Windows queue) "), "{none}");
    }

    #[test]
    fn ports_lists_each_printer_with_its_queues_found_by_usb_port() {
        let printer = |serial: &str, usb: Option<&str>| {
            let id = rongta_usb::Ieee1284Id::parse(&format!("MFG:RONGTA;MDL:80Series2;SN:{serial};"));
            let mut p = UsbPrinter::new(
                format!(r"\\?\usb#vid_0fe6&pid_811e#{serial}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"),
                serial.into(),
                0x0fe6,
                0x811e,
                Some(&id),
            );
            p.usb_port = usb.map(str::to_string);
            p
        };
        let queue = |name: &str, port: &str, rongta: bool| rongta_driver::queues::QueueInfo {
            name: name.into(),
            ports: port.into(),
            rongta,
        };
        let a = printer("GD100000000000001", Some("USB001"));
        let b = printer("GD1000000000A0002", Some("USB003"));
        let c = printer("GD1000000000000AA", None);
        let queues = [
            queue("FrontCounter", "USB001", true),
            queue("ReceiptPrinter_2", "USB003", true),
            // A queue of another driver on the same USB port is not ours.
            queue("Vendor", "USB003", false),
        ];
        let lines = ports_lines(&[a.clone(), b.clone(), c.clone()], &queues);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0], format!("{}  USB001  FrontCounter", a.port_name));
        assert_eq!(lines[1], format!("{}  USB003  ReceiptPrinter_2", b.port_name));
        assert_eq!(lines[2], format!("{}  (no USB port yet)  (no Windows queue)", c.port_name));
        // Every printer's port name is one the `--port` selector accepts.
        for p in [&a, &b, &c] {
            assert!(rongta_monreg::is_valid_port_name(&p.port_name), "{}", p.port_name);
        }
        // The same printer twice (case only) is listed once.
        let mut twin = a.clone();
        twin.port_name = a.port_name.to_ascii_uppercase();
        assert_eq!(ports_lines(&[a.clone(), twin], &queues).len(), 1);
        // A renamed queue is still found: by its USB port.
        let renamed = [queue("Kitchen", "USB001", true)];
        assert!(ports_lines(&[a.clone()], &renamed)[0].ends_with("  USB001  Kitchen"));
        assert_eq!(ports_lines(&[], &queues), vec!["no printers connected".to_string()]);
    }

    #[test]
    fn queue_settings_accept_only_queue_settings() {
        let sets = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let ok = sets(&["buzzer=V1", " cut_mode = NoCut "]);
        for all_users in [false, true] {
            let parsed = parse_queue_sets(&ok, all_users).unwrap();
            assert_eq!(parsed.ticket, vec![("buzzer", "V1"), ("cut_mode", "NoCut")]);
            assert!(parsed.props.is_empty());
        }
        // Printer properties: V0 or V1, only for every user.
        let mixed = sets(&["drawer_kick=V1", "buzzer=V0", "panel_buttons = V0"]);
        let parsed = parse_queue_sets(&mixed, true).unwrap();
        assert_eq!(parsed.ticket, vec![("buzzer", "V0")]);
        assert_eq!(parsed.props, vec![("drawer_kick", "V1"), ("panel_buttons", "V0")]);
        assert!(parse_queue_sets(&mixed, false).is_err());
        for bad in ["drawer_kick=V2", "drawer_kick=on", "panel_buttons=v1", "panel_buttons=1"] {
            assert!(parse_queue_sets(&sets(&[bad]), true).is_err(), "{bad}");
        }
        for bad in [
            "buzzer",
            "buzzer=",
            "drawer_kick=",
            "density=3",
            "no_such=1",
        ] {
            assert!(parse_queue_sets(&sets(&[bad]), true).is_err(), "{bad}");
        }
        assert!(parse_queue_sets(&sets(&["font=V0", "font=V1"]), false).is_err());
        assert!(parse_queue_sets(&sets(&["drawer_kick=V0", "drawer_kick=V1"]), true).is_err());
        let cli = Cli::try_parse_from([
            "wrongta-tool",
            "queue-settings",
            "Q",
            "--set",
            "buzzer=V1",
            "--all-users",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::QueueSettings { all_users: true, .. }));
        // Without --set, --all-users shows the default for every user.
        let cli = Cli::try_parse_from(["wrongta-tool", "queue-settings", "Q", "--all-users"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::QueueSettings { all_users: true, ref set, .. } if set.is_empty()
        ));
        assert!(parse_queue_sets(&[], true).unwrap().ticket.is_empty());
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

    #[test]
    fn queue_listing_names_its_scope() {
        use rongta_app::queue::Scope;
        assert_eq!(queue_source(Scope::CurrentUser, 9), "your own settings");
        assert!(queue_source(Scope::CurrentUser, 8).starts_with("you have no settings of your own"));
        assert!(queue_source(Scope::CurrentUser, 2).starts_with("you have no settings of your own"));
        assert_eq!(queue_source(Scope::AllUsers, 8), "the queue's default for every user");
        // A level 2 fallback is never shown as the user's own settings.
        assert!(queue_source(Scope::AllUsers, 2).contains("level 2"));
        assert!(!queue_source(Scope::AllUsers, 9).contains("your own"));
    }

    #[test]
    fn hidden_driver_add_options() {
        let options = |args: &[&str]| match parse(args).unwrap().command {
            Command::Install { ui_plugin, .. } => driver_add_options(ui_plugin),
            _ => panic!("not install"),
        };
        assert_eq!(options(&["install"]), DEFAULT_DRIVER_ADD);
        assert_eq!(
            options(&["install", "--ui-plugin"]),
            DriverAddOptions {
                include_ui_plugin: true,
            }
        );
        // The removed method switch is an error now.
        assert!(parse(&["install", "--driver-add-method", "ex-copy-new-files"]).is_err());
        let mut command = Cli::command();
        let install = command.find_subcommand_mut("install").unwrap();
        let help = install.render_long_help().to_string();
        assert!(help.contains("include-id"), "{help}");
        assert!(!help.contains("ui-plugin"), "{help}");
        assert!(!help.contains("check-only"), "{help}");
        match parse(&["install", "--check-only"]).unwrap().command {
            Command::Install { check_only, ui_plugin, .. } => assert!(check_only && !ui_plugin),
            _ => panic!("not install"),
        }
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

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("wrongta-tool").chain(args.iter().copied()))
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
}
