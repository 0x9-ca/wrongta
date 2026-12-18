//! `rongta-tool` - command-line replacement for Rongta's `PrinterTool`.
//!
//! The original GUI app (PrinterTool.exe + ToolUseDll.dll) combined USB/COM/
//! LPT/network device access with ESC/POS configuration dialogs and logo or
//! firmware downloads. This tool keeps the USB device and protocol core as
//! scriptable subcommands. COM, LPT and network printers, firmware download,
//! PDF417 and page mode were not carried over; barcode, QR, logo and
//! formatted-text printing are only in `rongta-gui`.
//!
//! Exit status: 0 on success, 1 on any error (`error: ...` on stderr), 2 for
//! a command-line usage error (from clap).
//!
//! Examples:
//!
//! ```text
//! rongta-tool list
//! rongta-tool info --port "RongtaUSB PORT:SN-ABC123"
//! rongta-tool status --port "RongtaUSB PORT:SN-ABC123"
//! rongta-tool test --id serial:ABC123
//! rongta-tool send --hex "1b 40 48 65 6c 6c 6f 0a"
//! ```
//!
//! Every device operation goes through [`rongta_app::App`] with
//! [`UsbBackend`], so it holds the device's cross-process lock (no
//! interleaving with a spooled job), re-checks the device identity at open
//! time and uses `--timeout` for the lock wait and all I/O.

mod select;
mod store;

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use rongta_app::{default_settings_dir, App, RegistryValues, UsbBackend};
use rongta_escpos::{CutMode, EscPos};
use rongta_settings::Section;
use rongta_usb::{enumerate, UsbPrinter};

use select::{select_index, Selector};

/// Largest accepted `--timeout` (one hour), in milliseconds.
const MAX_TIMEOUT_MS: u64 = 3_600_000;

#[derive(Parser)]
#[command(
    name = "rongta-tool",
    version,
    about = "Configure and test Rongta receipt printers",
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
    /// List ports known to the port monitor (connected + configured), or
    /// delete a configured one.
    Ports {
        #[command(subcommand)]
        action: Option<PortsAction>,
    },
    /// Launch the graphical version of the tool (rongta-gui next to this
    /// program, else in %ProgramFiles%\Rongta). Exits once it has started.
    Gui {
        /// Use simulated printers (no hardware needed). Saved settings and
        /// the Windows page still act on the real system.
        #[arg(long)]
        demo: bool,
    },
    /// Copy the program files to %ProgramFiles%\Rongta, install the port
    /// monitor and the driver, and create one queue per connected printer
    /// (Windows, run elevated).
    Install {
        /// Path to rongta_mon.dll, copied into System32 and loaded by the
        /// spooler as SYSTEM: use only a file in an administrator-only
        /// folder. Defaults to the copy next to rongta-tool.exe; needed only
        /// when there is none and the monitor is not registered yet.
        #[arg(long)]
        dll: Option<String>,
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
    /// Send the settings to the selected printer (configuration only; the
    /// Windows port settings are not updated).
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
    /// Read settings from an INI file and store them for the selected port
    /// (or as the default profile), including the port monitor settings.
    Import {
        /// INI file to read (as written by `settings export`).
        #[arg(long)]
        file: String,
    },
    /// Change one setting, store it, and optionally send it to the printer.
    Set {
        /// Setting id, e.g. "density" (see `settings list`).
        #[arg(value_name = "ID")]
        setting: String,
        /// New value: a bare integer ("12", no unit), on/off/true/false/
        /// yes/no/1/0 for toggles, or an option label (case-insensitive) or
        /// number for choices.
        value: String,
        /// Also send the settings to the printer.
        #[arg(long)]
        apply: bool,
    },
    /// Restore and store the defaults for the selected port (or the default
    /// profile).
    Reset,
}

#[derive(Subcommand)]
enum PortsAction {
    /// List the ports (the default).
    List,
    /// Remove a configured port and its stored settings (Windows,
    /// administrator). Refused while a print queue uses the port. A port
    /// whose printer is connected stays listed while it is connected.
    Delete {
        /// Port name, exactly as listed by `ports`.
        #[arg(value_name = "PORT")]
        name: String,
    },
}

#[derive(Subcommand)]
enum MonitorAction {
    /// Register the port monitor DLL with the spooler.
    Install {
        /// Path to rongta_mon.dll; copied into System32 and loaded by the
        /// spooler as SYSTEM, so use only a file in an administrator-only
        /// folder.
        #[arg(long)]
        dll: String,
    },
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
    // Before anything else: `install` and `ports delete` run elevated.
    #[cfg(windows)]
    rongta_driver::harden_dll_search();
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
            for (i, p) in printers.iter().enumerate() {
                println!(
                    "{:<48} {:04X}:{:04X}  --id {}{}",
                    p.port_name,
                    p.vid,
                    p.pid,
                    p.id,
                    if p.serial_conflict {
                        "  [serial shared with another printer]"
                    } else {
                        ""
                    }
                );
                if let Some(other) = select::case_collision(&printers, i) {
                    println!(
                        "  warning: differs from {} only in letter case; their port monitor \
                         settings cannot be kept apart",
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
            Some(PortsAction::Delete { name }) => delete_port_command(name),
        },
        Command::Gui { demo } => launch_gui(*demo),
        Command::Install { dll } => install_command(dll.as_deref()),
        Command::Uninstall { monitor } => uninstall_command(*monitor),
        Command::Queues => queues_command(),
        Command::Settings { action } => settings_command(cli, action),
        Command::Driver { action } => driver_command(action),
    }
}

/// Connected and configured ports. Names that differ only in letter case
/// are one registry key, so they are listed once (as the monitor does).
fn ports_command() -> Result<(), String> {
    let mut names = std::collections::BTreeMap::new();
    let enumerated = enumerate_printers();
    if let Ok(printers) = &enumerated {
        for p in printers {
            names
                .entry(p.port_name.to_ascii_lowercase())
                .or_insert_with(|| p.port_name.clone());
        }
    }
    #[cfg(windows)]
    for p in rongta_monreg::registry::list_ports() {
        names.entry(p.to_ascii_lowercase()).or_insert(p);
    }
    if names.is_empty() {
        println!("no ports");
    }
    for name in names.values() {
        println!("{name}");
    }
    // The list is incomplete when enumeration failed: say so.
    enumerated.map(drop)
}

/// Remove a configured port from the port monitor's registry store.
#[cfg(windows)]
fn delete_port_command(name: &str) -> Result<(), String> {
    if !rongta_monreg::is_valid_port_name(name) {
        return Err(format!("{name:?} is not a RongtaUSB port name"));
    }
    let queues = rongta_driver::install::queues_using_port(name)?;
    if !queues.is_empty() {
        return Err(format!(
            "{name} is used by the print queue(s) {}; remove them or move them to another \
             port first",
            queues.join(", ")
        ));
    }
    match rongta_monreg::registry::delete_port(name) {
        Ok(()) => {
            println!("deleted port {name}");
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("{name} is not a configured port"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Err(format!(
            "cannot delete {name}: {e}; run the tool as administrator"
        )),
        Err(e) => Err(format!("cannot delete {name}: {e}")),
    }
}

#[cfg(not(windows))]
fn delete_port_command(_name: &str) -> Result<(), String> {
    Err("ports are only configured on Windows".into())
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
        "rongta-gui.exe"
    } else {
        "rongta-gui"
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
                "{exe_name} was not found next to rongta-tool or in the install folder"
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
/// With `--port`/`--id` (or exactly one printer connected) the printer is
/// selected and its settings are loaded: the user's INI profile with the
/// port monitor's per-port values (edited on the printer's property page)
/// merged over it. Without any printer the default profile is used. With
/// several printers and no selector this fails rather than silently using
/// the default profile.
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
    if let Some(port) = app.selected_printer().map(|p| p.port_name.clone()) {
        if let Some(stored) = store::load(&port) {
            let current: RegistryValues = stored.into_iter().collect();
            let overrides: Vec<_> = app
                .registry_overrides(&port, &current)
                .into_iter()
                .collect();
            for problem in store::merge_stored(&mut app.settings, &overrides) {
                eprintln!("warning: {problem}");
            }
        }
    }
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

/// Write changed non-secret settings to the port monitor's store for the
/// selected port (when the monitor has an entry for it).
fn sync_port_store(app: &App) -> Result<(), String> {
    let Some(index) = app.selected else {
        return Ok(());
    };
    let Some(printer) = app.printers.get(index) else {
        return Ok(());
    };
    if let Some(other) = select::case_collision(&app.printers, index) {
        return Err(format!(
            "{} and {} differ only in letter case and would share one port monitor \
             registry entry; their settings were not written there",
            printer.port_name, other.port_name
        ));
    }
    match store::sync(&printer.port_name, &app.settings)? {
        store::SyncOutcome::NoPort | store::SyncOutcome::UpToDate => {}
        store::SyncOutcome::Updated(n) => println!(
            "updated {n} value(s) in the port monitor settings of {}",
            printer.port_name
        ),
    }
    Ok(())
}

/// Remember the port registry values as they are now, after the selected
/// port's settings were saved, so a later load keeps this user's own values
/// (see [`rongta_app::registry_overrides`]).
fn remember_port_store(app: &App, port: &str) {
    if let Some(stored) = store::load(port) {
        let current: RegistryValues = stored.into_iter().collect();
        if let Err(e) = app.record_registry_snapshot(port, &current) {
            eprintln!("warning: {e}");
        }
    }
}

/// [`save_local`] followed by [`sync_port_store`].
fn persist(app: &mut App) -> Result<(), String> {
    let port = save_local(app)?;
    let synced = sync_port_store(app);
    if let Some(port) = port {
        remember_port_store(app, &port);
    }
    synced
}

fn print_settings(app: &App) {
    for section in Section::ALL {
        println!("[{}]", section.key());
        for def in rongta_settings::defs_in(section) {
            println!("  {:<28} {}", def.id, app.settings.display(def.id));
        }
    }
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
            println!("applied the settings to {port}");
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
            if store::load(&port).is_some() {
                println!(
                    "port monitor settings: values changed there since this profile was \
                     saved are merged over it"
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
            app.settings = rongta_settings::PrinterSettings::from_ini(&text)
                .map_err(|e| format!("cannot import {file}: {e}"))?;
            app.dirty = true;
            println!("imported {file}");
            persist(&mut app)
        }
        SettingsAction::Set {
            setting: id,
            value,
            apply,
        } => {
            let parsed = rongta_settings::parse_value(id, value)?;
            app.set_setting(id, parsed)?;
            if *apply {
                // Fail before storing anything when there is no printer.
                app.require_printer()?;
            }
            let saved_port = save_local(&mut app)?;
            // Apply even when the port monitor store could not be updated,
            // then report that failure.
            let synced = sync_port_store(&app);
            if let Some(port) = saved_port {
                remember_port_store(&app, &port);
            }
            println!("{}", app.setting_label(id));
            if *apply {
                app.apply_settings(&mut backend)?;
                println!("applied the settings to the printer");
            }
            synced
        }
        SettingsAction::Reset => {
            app.reset_settings();
            println!("settings reset to defaults");
            persist(&mut app)
        }
    }
}

#[cfg(windows)]
fn install_command(dll: Option<&str>) -> Result<(), String> {
    use rongta_settings::PrinterSettings;
    let mut printers = enumerate_printers()?;
    // Ports whose names differ only in case would share one registry entry.
    let colliding: Vec<String> = (0..printers.len())
        .filter(|&i| select::case_collision(&printers, i).is_some())
        .map(|i| printers[i].port_name.clone())
        .collect();
    printers.retain(|p| !colliding.contains(&p.port_name));

    let dll = dll.map(std::path::PathBuf::from).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| {
                exe.parent()
                    .map(|dir| dir.join(rongta_driver::install::MONITOR_DLL))
            })
            .filter(|path| path.is_file())
    });
    if dll.is_none() {
        let registered = rongta_driver::install::monitor_registered()
            .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
        if !registered {
            return Err(
                "the port monitor is not installed yet: pass --dll <rongta_mon.dll>".into(),
            );
        }
    }
    let settings_dir = default_settings_dir();
    let report = rongta_driver::install::install_all(dll.as_deref(), &printers, |printer| {
        let port = &printer.port_name;
        let profile = rongta_app::load_port_profile(&settings_dir, port, Some(printer))
            .or_else(|| rongta_app::read_profile(&settings_dir.join("default.ini")));
        let mut settings = match profile {
            Some(profile) => {
                for warning in &profile.warnings {
                    eprintln!("warning: {warning}");
                }
                profile.settings
            }
            None => PrinterSettings::default(),
        };
        // Keep values an administrator set on the property page.
        if let Some(stored) = store::load(port) {
            let current: RegistryValues = stored.into_iter().collect();
            let overrides: Vec<_> =
                rongta_app::port_registry_overrides(&settings_dir, port, &current)
                    .into_iter()
                    .collect();
            for problem in store::merge_stored(&mut settings, &overrides) {
                eprintln!("warning: {problem}");
            }
        }
        settings
    });
    print!("{}", report.summary());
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

#[cfg(not(windows))]
fn install_command(_dll: Option<&str>) -> Result<(), String> {
    Err("installing the Windows printer driver is only possible on Windows".into())
}

#[cfg(windows)]
fn uninstall_command(monitor: bool) -> Result<(), String> {
    for queue in rongta_driver::install::remove_all_queues()? {
        println!("removed queue {queue}");
    }
    if monitor {
        print_monitor_removal(rongta_driver::install::remove_monitor()?);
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
        check_architecture, install_monitor, monitor_registered, remove_monitor, MonitorInstall,
        MONITOR_DLL, MONITOR_NAME,
    };
    match action {
        MonitorAction::Install { dll } => {
            match install_monitor(std::path::Path::new(dll))? {
                MonitorInstall::Registered => {
                    println!("registered {MONITOR_NAME} ({MONITOR_DLL})")
                }
                MonitorInstall::UpToDate => {
                    println!("{MONITOR_NAME} is already registered and up to date")
                }
                MonitorInstall::RestartRequired => println!(
                    "updated {MONITOR_DLL}; restart the Print Spooler service (or Windows) \
                     to load it"
                ),
            }
            Ok(())
        }
        MonitorAction::Uninstall => {
            print_monitor_removal(remove_monitor()?);
            Ok(())
        }
        MonitorAction::Status => {
            let registered = monitor_registered()
                .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
            if registered {
                println!("{MONITOR_NAME} is registered");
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
    Err("the port monitor can only be installed on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("rongta-tool").chain(args.iter().copied()))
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
    fn ports_lists_by_default_and_deletes_by_name() {
        assert!(matches!(
            parse(&["ports"]).unwrap().command,
            Command::Ports { action: None }
        ));
        match parse(&["ports", "delete", "RongtaUSB PORT:ID-5_1_0_2"])
            .unwrap()
            .command
        {
            Command::Ports {
                action: Some(PortsAction::Delete { name }),
            } => assert_eq!(name, "RongtaUSB PORT:ID-5_1_0_2"),
            _ => panic!("wrong command"),
        }
        assert!(parse(&["ports", "delete"]).is_err());
    }

    #[test]
    fn send_needs_exactly_one_payload() {
        assert!(parse(&["send"]).is_err());
        assert!(parse(&["send", "--hex", "1b", "--text", "x"]).is_err());
        assert!(parse(&["send", "--text", "x"]).is_ok());
        assert!(parse(&["send", "--hex", "1b 40"]).is_ok());
    }
}
