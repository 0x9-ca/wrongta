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
use rongta_escpos::{CutMode, EscPos, StatusReport};
use rongta_usb::{enumerate, Connection, DeviceId, Transport, UsbPrinter};

#[derive(Parser)]
#[command(name = "rongta-tool", version, about = "Configure and test Rongta receipt printers")]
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
                println!("{:<48} {:04X}:{:04X}  {}", p.port_name, p.vid, p.pid, p.path);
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
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout)) {
                if n > 0 {
                    report.printer = rongta_escpos::PrinterStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(2);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout)) {
                if n > 0 {
                    report.offline = rongta_escpos::OfflineStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(3);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout)) {
                if n > 0 {
                    report.error = rongta_escpos::ErrorStatus::from_byte(buf[0]);
                }
            }
            let mut esc = EscPos::new();
            esc.status_request(4);
            if let Ok(n) = conn.query(esc.as_bytes(), &mut buf, Duration::from_millis(cli.timeout)) {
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
    }
}

fn print_info(p: &UsbPrinter) {
    println!("port:          {}", p.port_name);
    println!("identity:      {}", p.id);
    println!("vid/pid:       {:04X}:{:04X}", p.vid, p.pid);
    println!("manufacturer:  {}", p.manufacturer.as_deref().unwrap_or("?"));
    println!("model:         {}", p.model.as_deref().unwrap_or("?"));
    println!("serial:        {}", p.serial.as_deref().unwrap_or("?"));
    println!("usb instance:  {}", p.instance);
    println!("device path:   {}", p.path);
}

fn with_conn(cli: &Cli, f: impl FnOnce(&mut Connection) -> Result<(), String>) -> Result<(), String> {
    let printer = select(cli)?;
    let mut conn =
        Connection::open_printer(&printer).map_err(|e| format!("cannot open {}: {e}", printer.port_name))?;
    conn.set_timeout(Duration::from_millis(cli.timeout));
    let result = f(&mut conn);
    result
}

fn write(conn: &mut Connection, data: &[u8]) -> Result<(), String> {
    conn.write_all(data).map_err(|e| format!("write failed: {e}"))
}

fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let cleaned: String = s.chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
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
        Ok(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..n as usize])))
    }

    fn is_registered() -> bool {
        unsafe {
            let mut needed = 0u32;
            let mut returned = 0u32;
            EnumMonitorsW(std::ptr::null(), 2, std::ptr::null_mut(), 0, &mut needed, &mut returned);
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
