//! `rongta-tool` - command-line replacement for Rongta's `PrinterTool`.
//!
//! The original GUI app (PrinterTool.exe + ToolUseDll.dll) combined USB/COM/
//! LPT/network device access with ESC/POS configuration dialogs and logo or
//! firmware downloads. This tool keeps the device and protocol core as
//! scriptable subcommands.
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

use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use rongta_app::{default_settings_dir, App, UsbBackend};
use rongta_escpos::{CutMode, EscPos, StatusReport};
use rongta_settings::Section;
use rongta_usb::{enumerate, Connection, DeviceId, Transport, UsbPrinter};

#[derive(Parser)]
#[command(
    name = "rongta-tool",
    version,
    about = "Configure and test Rongta receipt printers"
)]
struct Cli {
    /// Target port name, e.g. "RongtaUSB PORT:SN-ABC123".
    #[arg(long, global = true)]
    port: Option<String>,
    /// Target device identity, e.g. "serial:ABC123" or "instance:5&1&0".
    #[arg(long)]
    id: Option<String>,
    /// I/O timeout in milliseconds.
    #[arg(long, global = true, default_value_t = 3000)]
    timeout: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List connected printers with their stable identities.
    List,
    /// Show detailed information for one printer.
    Info,
    /// Query printer status.
    Status,
    /// Print a self-test receipt.
    Test,
    /// Initialize the printer.
    Init,
    /// Feed paper and cut.
    Cut {
        #[arg(long, default_value_t = 1)]
        feed: u8,
        #[arg(long, value_enum, default_value_t = CutArg::Partial)]
        mode: CutArg,
    },
    /// Send raw bytes: hex ("1b 40 0a") or text.
    Send {
        #[arg(long, conflicts_with = "text")]
        hex: Option<String>,
        #[arg(long)]
        text: Option<String>,
    },
    /// Query the printer's IEEE-1284 identity string.
    Id,
    /// Manage the port monitor registration (Windows, administrator).
    Monitor {
        #[command(subcommand)]
        action: MonitorAction,
    },
    /// List ports known to the port monitor (connected + configured).
    Ports,
    /// Launch the graphical version of the tool.
    Gui {
        /// Use simulated printers (no hardware needed).
        #[arg(long)]
        demo: bool,
    },
    /// Install the port monitor, driver and one queue per printer (Windows, administrator).
    Install {
        /// Path to rongta_mon.dll. Required the first time.
        #[arg(long)]
        dll: Option<String>,
    },
    /// Remove the Rongta print queues (Windows, administrator).
    Uninstall {
        /// Also remove the port monitor registration.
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
        #[arg(long, default_value_t = 80)]
        paper: u32,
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
    /// Send the settings to the selected printer.
    Apply,
    /// Store the settings for the selected port on disk.
    Save,
    /// Load stored settings for the selected port.
    Load,
    /// Write settings to an INI file.
    Export {
        #[arg(long)]
        file: String,
    },
    /// Read settings from an INI file.
    Import {
        #[arg(long)]
        file: String,
    },
    /// Change one setting, store it, and optionally send it to the printer.
    Set {
        /// Setting id, e.g. "density" (see `settings list`).
        id: String,
        /// New value, e.g. "12", "on" or an option label.
        value: String,
        /// Also send the settings to the printer.
        #[arg(long)]
        apply: bool,
    },
    /// Restore defaults.
    Reset,
}

#[derive(Subcommand)]
enum MonitorAction {
    /// Register the port monitor DLL with the spooler.
    Install {
        /// Path to rongta_mon.dll; copied into the system directory.
        #[arg(long)]
        dll: String,
    },
    /// Remove the port monitor registration.
    Uninstall,
    /// Show whether the monitor is registered.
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
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn select(cli: &Cli) -> Result<UsbPrinter, String> {
    let printers = enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))?;
    if let Some(id) = &cli.id {
        return printers
            .into_iter()
            .find(|p| p.id.to_string() == *id || p.id.token() == *id)
            .ok_or_else(|| format!("no printer with identity {id}"));
    }
    if let Some(port) = &cli.port {
        return printers
            .into_iter()
            .find(|p| p.port_name.eq_ignore_ascii_case(port))
            .ok_or_else(|| format!("no printer for port {port}"));
    }
    if printers.len() == 1 {
        return Ok(printers.into_iter().next().unwrap());
    }
    if printers.is_empty() {
        return Err("no USB printer found".into());
    }
    let names: Vec<String> = printers.iter().map(|p| p.port_name.clone()).collect();
    Err(format!(
        "several printers connected, select one with --port or --id:\n  {}",
        names.join("\n  ")
    ))
}

fn run(cli: Cli) -> Result<(), String> {
    match &cli.command {
        Command::List => {
            let printers = enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))?;
            if printers.is_empty() {
                println!("no USB printer found");
            }
            for p in printers {
                println!(
                    "{:<48} {:04X}:{:04X}  {}",
                    p.port_name, p.vid, p.pid, p.path
                );
            }
            Ok(())
        }
        Command::Info => {
            let p = select(&cli)?;
            print_info(&p);
            Ok(())
        }
        Command::Status => with_conn(&cli, |conn| {
            let mut report = StatusReport::default();
            let mut buf = [0u8; 16];
            let mut esc = EscPos::new();
            esc.status_request(1);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout))
            {
                if n > 0 {
                    report.printer = rongta_escpos::PrinterStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(2);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout))
            {
                if n > 0 {
                    report.offline = rongta_escpos::OfflineStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(3);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout))
            {
                if n > 0 {
                    report.error = rongta_escpos::ErrorStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(4);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout))
            {
                if n > 0 {
                    report.paper = rongta_escpos::PaperStatus::from_byte(buf[0]);
                }
            }
            println!("{}", report.summary());
            println!("{report:#?}");
            Ok(())
        }),
        Command::Test => with_conn(&cli, |conn| {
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
            write(conn, esc.as_bytes())
        }),
        Command::Init => with_conn(&cli, |conn| {
            let mut esc = EscPos::new();
            esc.init();
            write(conn, esc.as_bytes())
        }),
        Command::Cut { feed, mode } => with_conn(&cli, |conn| {
            let mut esc = EscPos::new();
            esc.feed(*feed).cut((*mode).into());
            write(conn, esc.as_bytes())
        }),
        Command::Send { hex, text } => with_conn(&cli, |conn| {
            let data = if let Some(hex) = hex {
                parse_hex(hex)?
            } else if let Some(text) = text {
                text.as_bytes().to_vec()
            } else {
                return Err("give --hex or --text".into());
            };
            write(conn, &data)
        }),
        Command::Id => {
            let p = select(&cli)?;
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
        Command::Ports => {
            let mut names = std::collections::BTreeSet::new();
            if let Ok(printers) = enumerate() {
                for p in printers {
                    names.insert(p.port_name);
                }
            }
            #[cfg(windows)]
            for p in rongta_mon::registry::list_ports() {
                names.insert(p);
            }
            if names.is_empty() {
                println!("no ports");
            }
            for n in names {
                println!("{n}");
            }
            Ok(())
        }
        Command::Gui { demo } => launch_gui(*demo),
        Command::Install { dll } => install_command(dll.as_deref()),
        Command::Uninstall { monitor } => uninstall_command(*monitor),
        Command::Queues => queues_command(),
        Command::Settings { action } => settings_command(&cli, action),
        Command::Driver { action } => driver_command(action),
    }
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

/// Start the separate GUI executable that ships next to this binary.
fn launch_gui(demo: bool) -> Result<(), String> {
    use std::path::PathBuf;
    let exe_name = if cfg!(windows) {
        "rongta-gui.exe"
    } else {
        "rongta-gui"
    };
    let candidate = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(exe_name)))
        .filter(|path| path.exists())
        .unwrap_or_else(|| PathBuf::from(exe_name));
    let mut command = std::process::Command::new(&candidate);
    if demo {
        command.arg("--demo");
    }
    command
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", candidate.display()))?;
    Ok(())
}

/// Build an [`App`] for the printer selected with `--port`/`--id`.
fn settings_app(cli: &Cli) -> Result<(App, UsbBackend), String> {
    let mut app = App::new(default_settings_dir());
    let mut backend = UsbBackend;
    // Settings are useful without a connected printer (offline profile,
    // export/import). Only an explicit selection requires enumeration.
    if let Err(e) = app.refresh(&mut backend) {
        if cli.port.is_some() || cli.id.is_some() {
            return Err(e);
        }
        app.log
            .push(rongta_app::LogEntry::info(format!("no printer: {e}")));
    }
    if app.selected_printer().is_none() {
        if let Some(settings) = app.load_default_settings() {
            app.settings = settings;
        }
    }
    if let Some(wanted) = cli.port.as_deref().or(cli.id.as_deref()) {
        let index = app
            .printers
            .iter()
            .position(|p| {
                p.port_name.eq_ignore_ascii_case(wanted)
                    || p.id.to_string() == wanted
                    || p.id.token() == wanted
            })
            .ok_or_else(|| format!("no printer matches {wanted}"))?;
        app.select(index);
    }
    Ok((app, backend))
}

/// Mirror settings into the port monitor's registry key (Windows driver).
#[cfg(windows)]
fn sync_port_registry(app: &App) {
    if let Some(printer) = app.selected_printer() {
        for (id, value) in app.settings.port_values() {
            let text = match value {
                rongta_settings::SettingValue::Bool(b) => {
                    if b {
                        "1".to_string()
                    } else {
                        "0".to_string()
                    }
                }
                rongta_settings::SettingValue::Number(n) => n.to_string(),
                rongta_settings::SettingValue::Text(s) => s,
            };
            rongta_mon::registry::save_setting(&printer.port_name, id, &text);
        }
    }
}

#[cfg(not(windows))]
fn sync_port_registry(_app: &App) {}

fn settings_command(cli: &Cli, action: &SettingsAction) -> Result<(), String> {
    let (mut app, mut backend) = settings_app(cli)?;
    match action {
        SettingsAction::List => {
            for section in Section::ALL {
                println!("[{}]", section.key());
                for def in rongta_settings::defs_in(section) {
                    println!("  {:<28} {}", def.id, app.settings.display(def.id));
                }
            }
            Ok(())
        }
        SettingsAction::Apply => {
            if app.selected_printer().is_none() {
                return Err("no printer selected".into());
            }
            sync_port_registry(&app);
            app.apply_settings(&mut backend)
        }
        SettingsAction::Save => {
            app.save_settings()?;
            sync_port_registry(&app);
            Ok(())
        }
        SettingsAction::Load => {
            let port = app
                .selected_printer()
                .map(|p| p.port_name.clone())
                .ok_or_else(|| "no printer selected".to_string())?;
            app.settings = app
                .load_settings_for(&port)
                .ok_or_else(|| format!("no saved settings for {port}"))?;
            println!("loaded settings for {port}");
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
            app.settings = rongta_settings::PrinterSettings::from_ini(&text)?;
            println!("imported {file}");
            Ok(())
        }
        SettingsAction::Set { id, value, apply } => {
            let parsed = rongta_settings::parse_value(id, value)?;
            app.set_setting(id, parsed)?;
            if app.selected_printer().is_some() {
                app.save_settings()?;
                sync_port_registry(&app);
            } else {
                app.save_default_settings()?;
            }
            println!("{}", app.setting_label(id));
            if *apply {
                if app.selected_printer().is_none() {
                    return Err("no printer selected".into());
                }
                app.apply_settings(&mut backend)?;
            }
            Ok(())
        }
        SettingsAction::Reset => {
            app.reset_settings();
            println!("settings reset to defaults");
            Ok(())
        }
    }
}

#[cfg(windows)]
fn install_command(dll: Option<&str>) -> Result<(), String> {
    use rongta_settings::PrinterSettings;
    let printers =
        rongta_usb::enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))?;
    let dll = dll.map(std::path::PathBuf::from).or_else(|| {
        std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("rongta_mon.dll")))
            .filter(|path| path.exists())
    });
    if dll.is_none() && !rongta_driver::install::monitor_registered() {
        return Err("the port monitor is not installed yet: pass --dll <rongta_mon.dll>".into());
    }
    let settings_dir = default_settings_dir();
    let report = rongta_driver::install::install_all(dll.as_deref(), &printers, |printer| {
        let safe: String = printer
            .port_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        std::fs::read_to_string(settings_dir.join(format!("{safe}.ini")))
            .ok()
            .and_then(|text| PrinterSettings::from_ini(&text).ok())
            .or_else(|| {
                std::fs::read_to_string(settings_dir.join("default.ini"))
                    .ok()
                    .and_then(|text| PrinterSettings::from_ini(&text).ok())
            })
            .unwrap_or_default()
    });
    print!("{}", report.summary());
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
        rongta_driver::install::remove_monitor()?;
        println!("removed the port monitor registration");
    }
    Ok(())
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
    println!("usb instance:  {}", p.instance);
    println!("device path:   {}", p.path);
}

fn with_conn(
    cli: &Cli,
    f: impl FnOnce(&mut Connection) -> Result<(), String>,
) -> Result<(), String> {
    let printer = select(cli)?;
    let mut conn = Connection::open_printer(&printer)
        .map_err(|e| format!("cannot open {}: {e}", printer.port_name))?;
    conn.set_timeout(Duration::from_millis(cli.timeout));
    f(&mut conn)
}

fn write(conn: &mut Connection, data: &[u8]) -> Result<(), String> {
    conn.write_all(data)
        .map_err(|e| format!("write failed: {e}"))
}

fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = s
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',')
        .collect();
    if cleaned.len() % 2 != 0 {
        return Err("hex input must have an even number of digits".into());
    }
    (0..cleaned.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&cleaned[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

// Keep DeviceId reachable for documentation builds.
#[allow(dead_code)]
fn _device_id_example() -> DeviceId {
    DeviceId::Serial("ABC123".into())
}

/// Name under which the port monitor is registered with the spooler.
pub const MONITOR_NAME: &str = "RongtaUSB Printer Monitor";
/// File name of the monitor DLL inside the system directory.
pub const MONITOR_DLL: &str = "rongta_mon.dll";

#[cfg(windows)]
fn monitor_command(action: &MonitorAction) -> Result<(), String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::Graphics::Printing::{
        AddMonitorW, DeleteMonitorW, EnumMonitorsW, MONITOR_INFO_2W,
    };
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn system_dir() -> Result<std::path::PathBuf, String> {
        let mut buf = [0u16; 260];
        let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 {
            return Err("cannot locate the system directory".into());
        }
        Ok(std::path::PathBuf::from(String::from_utf16_lossy(
            &buf[..n as usize],
        )))
    }

    fn is_registered() -> bool {
        unsafe {
            let mut needed = 0u32;
            let mut returned = 0u32;
            EnumMonitorsW(
                std::ptr::null(),
                2,
                std::ptr::null_mut(),
                0,
                &mut needed,
                &mut returned,
            );
            if needed == 0 {
                return false;
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = EnumMonitorsW(
                std::ptr::null(),
                2,
                buf.as_mut_ptr(),
                needed,
                &mut needed,
                &mut returned,
            );
            if ok == 0 {
                return false;
            }
            let entries = buf.as_ptr() as *const MONITOR_INFO_2W;
            let name = wide(MONITOR_NAME);
            (0..returned as usize).any(|i| {
                let entry = &*entries.add(i);
                let mut len = 0;
                while *entry.pName.add(len) != 0 {
                    len += 1;
                }
                std::slice::from_raw_parts(entry.pName, len) == &name[..len]
            })
        }
    }

    match action {
        MonitorAction::Install { dll } => {
            let dest = system_dir()?.join(MONITOR_DLL);
            std::fs::copy(dll, &dest)
                .map_err(|e| format!("cannot copy {dll} to {}: {e}", dest.display()))?;
            let name = wide(MONITOR_NAME);
            let dll_name = wide(MONITOR_DLL);
            let info = MONITOR_INFO_2W {
                pName: name.as_ptr() as *mut u16,
                pEnvironment: std::ptr::null_mut(),
                pDLLName: dll_name.as_ptr() as *mut u16,
            };
            let ok = unsafe { AddMonitorW(std::ptr::null(), 2, &info as *const _ as *const u8) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                // 1800 = ERROR_PRINT_MONITOR_ALREADY_INSTALLED
                if err != 1800 && !is_registered() {
                    return Err(format!("AddMonitor failed with error {err}"));
                }
                println!("monitor was already registered, updated {MONITOR_DLL}");
            } else {
                println!("registered {MONITOR_NAME} ({MONITOR_DLL})");
            }
            Ok(())
        }
        MonitorAction::Uninstall => {
            if !is_registered() {
                println!("{MONITOR_NAME} is not registered");
                return Ok(());
            }
            let name = wide(MONITOR_NAME);
            let ok = unsafe { DeleteMonitorW(std::ptr::null(), std::ptr::null(), name.as_ptr()) };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(format!("DeleteMonitor failed with error {err}"));
            }
            println!("removed {MONITOR_NAME}");
            Ok(())
        }
        MonitorAction::Status => {
            if is_registered() {
                println!("{MONITOR_NAME} is registered");
            } else {
                println!("{MONITOR_NAME} is not registered");
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
fn monitor_command(_action: &MonitorAction) -> Result<(), String> {
    Err("the port monitor can only be installed on Windows".into())
}
