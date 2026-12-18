//! Application state shared by the CLI and the GUI.
//!
//! The original `PrinterTool.exe` mixed dialog code with device access. Here
//! all state changes and printer operations live in [`App`], behind the
//! [`Backend`] trait. The GUI is a thin view over the same object the CLI
//! uses, and tests drive it with [`MockBackend`].

use std::path::{Path, PathBuf};
use std::time::Duration;

use rongta_escpos::{CutMode, EscPos, StatusReport};
use rongta_settings::{def, PrinterSettings, Section, SettingValue};
use rongta_usb::{UsbPrinter, DEFAULT_TIMEOUT};

/// A printer connection as seen by the application.
pub trait Connection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String>;
    fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String>;
    fn device_path(&self) -> &str;
}

/// Device access used by [`App`]. The real implementation is [`UsbBackend`];
/// tests use [`MockBackend`].
pub trait Backend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String>;
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String>;
}

/// [`Backend`] backed by `rongta-usb`.
pub struct UsbBackend;

impl Backend for UsbBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        rongta_usb::enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        struct UsbConnection(rongta_usb::Connection);
        impl Connection for UsbConnection {
            fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
                use rongta_usb::Transport;
                self.0.write_all(data).map_err(|e| e.to_string())
            }
            fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
                use rongta_usb::Transport;
                let mut buf = vec![0u8; 256];
                let n = self
                    .0
                    .query(data, &mut buf, timeout)
                    .map_err(|e| e.to_string())?;
                buf.truncate(n);
                Ok(buf)
            }
            fn device_path(&self) -> &str {
                self.0.device_path()
            }
        }
        let conn = rongta_usb::Connection::open_printer(printer)
            .map_err(|e| format!("cannot open {}: {e}", printer.port_name))?;
        Ok(Box::new(UsbConnection(conn)))
    }
}

/// One line in the activity log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub kind: LogKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Info,
    Success,
    Error,
    Sent,
    Received,
}

impl LogEntry {
    pub fn info(message: impl Into<String>) -> Self {
        LogEntry {
            kind: LogKind::Info,
            message: message.into(),
        }
    }
    pub fn success(message: impl Into<String>) -> Self {
        LogEntry {
            kind: LogKind::Success,
            message: message.into(),
        }
    }
    pub fn error(message: impl Into<String>) -> Self {
        LogEntry {
            kind: LogKind::Error,
            message: message.into(),
        }
    }
    pub fn sent(message: impl Into<String>) -> Self {
        LogEntry {
            kind: LogKind::Sent,
            message: message.into(),
        }
    }
    pub fn received(message: impl Into<String>) -> Self {
        LogEntry {
            kind: LogKind::Received,
            message: message.into(),
        }
    }
}

/// Formatting for a quick text/logo test page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestPage {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub bold: bool,
    pub align_center: bool,
    pub width: u8,
    pub height: u8,
    pub cut: bool,
    pub feed: u8,
}

impl Default for TestPage {
    fn default() -> Self {
        TestPage {
            title: "RONGTA".into(),
            subtitle: "Printer test".into(),
            body: "1234567890 ABCDEFGHIJ\nESC/POS test page".into(),
            bold: true,
            align_center: true,
            width: 1,
            height: 1,
            cut: true,
            feed: 2,
        }
    }
}

impl TestPage {
    pub fn encode(&self) -> Vec<u8> {
        let mut esc = EscPos::new();
        esc.init();
        esc.align(if self.align_center {
            rongta_escpos::Align::Center
        } else {
            rongta_escpos::Align::Left
        });
        esc.bold(self.bold)
            .size(self.width, self.height)
            .line(&self.title);
        esc.size(1, 1).bold(false).line(&self.subtitle);
        esc.line("========================")
            .align(rongta_escpos::Align::Left);
        for line in self.body.lines() {
            esc.line(line);
        }
        esc.feed(self.feed);
        if self.cut {
            esc.cut(CutMode::Partial);
        }
        esc.into_bytes()
    }
}

/// The whole application state.
pub struct App {
    pub printers: Vec<UsbPrinter>,
    pub selected: Option<usize>,
    pub status: Option<StatusReport>,
    pub status_raw: Option<[Option<u8>; 4]>,
    pub settings: PrinterSettings,
    pub settings_dir: PathBuf,
    pub log: Vec<LogEntry>,
    pub timeout: Duration,
    pub last_error: Option<String>,
    pub dirty: bool,
    pub test_page: TestPage,
}

impl App {
    /// New application; settings are kept in `settings_dir` (one INI per port).
    pub fn new(settings_dir: impl Into<PathBuf>) -> Self {
        App {
            printers: Vec::new(),
            selected: None,
            status: None,
            status_raw: None,
            settings: PrinterSettings::default(),
            settings_dir: settings_dir.into(),
            log: vec![LogEntry::info("Ready")],
            timeout: DEFAULT_TIMEOUT,
            last_error: None,
            dirty: false,
            test_page: TestPage::default(),
        }
    }

    pub fn selected_printer(&self) -> Option<&UsbPrinter> {
        self.selected.and_then(|i| self.printers.get(i))
    }

    /// Re-enumerate printers, keeping the current selection by port name.
    pub fn refresh(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let previous = self.selected_printer().map(|p| p.port_name.clone());
        self.printers = backend.printers()?;
        self.selected = previous
            .and_then(|name| self.printers.iter().position(|p| p.port_name == name))
            .or(if self.printers.is_empty() {
                None
            } else {
                Some(0)
            });
        self.log.push(LogEntry::info(format!(
            "Found {} printer{}",
            self.printers.len(),
            if self.printers.len() == 1 { "" } else { "s" }
        )));
        if let Some(index) = self.selected {
            self.select(index);
        } else {
            self.settings = PrinterSettings::default();
        }
        Ok(())
    }

    /// Select a printer and load its stored settings.
    pub fn select(&mut self, index: usize) {
        if index >= self.printers.len() {
            return;
        }
        self.selected = Some(index);
        self.status = None;
        self.status_raw = None;
        self.settings = self
            .load_settings_for(&self.printers[index].port_name)
            .or_else(|| self.load_default_settings())
            .unwrap_or_default();
        self.dirty = false;
    }

    fn settings_file(&self, port: &str) -> PathBuf {
        let safe: String = port
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.settings_dir.join(format!("{safe}.ini"))
    }

    pub fn load_settings_for(&self, port: &str) -> Option<PrinterSettings> {
        let text = std::fs::read_to_string(self.settings_file(port)).ok()?;
        PrinterSettings::from_ini(&text).ok()
    }

    /// Profile used when no printer (or no per-port profile) is available.
    pub fn default_profile_path(&self) -> PathBuf {
        self.settings_dir.join("default.ini")
    }

    pub fn load_default_settings(&self) -> Option<PrinterSettings> {
        let text = std::fs::read_to_string(self.default_profile_path()).ok()?;
        PrinterSettings::from_ini(&text).ok()
    }

    pub fn save_default_settings(&mut self) -> Result<(), String> {
        std::fs::create_dir_all(&self.settings_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.settings_dir.display()))?;
        let path = self.default_profile_path();
        std::fs::write(&path, self.settings.to_ini())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        self.log.push(LogEntry::success(format!(
            "Saved default profile to {}",
            path.display()
        )));
        Ok(())
    }

    /// Persist the current settings for the selected printer.
    pub fn save_settings(&mut self) -> Result<(), String> {
        let port = self
            .selected_printer()
            .map(|p| p.port_name.clone())
            .ok_or_else(|| "no printer selected".to_string())?;
        std::fs::create_dir_all(&self.settings_dir)
            .map_err(|e| format!("cannot create {}: {e}", self.settings_dir.display()))?;
        let path = self.settings_file(&port);
        std::fs::write(&path, self.settings.to_ini())
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        self.dirty = false;
        self.log.push(LogEntry::success(format!(
            "Saved settings to {}",
            path.display()
        )));
        Ok(())
    }

    pub fn set_setting(&mut self, id: &str, value: SettingValue) -> Result<(), String> {
        self.settings.set(id, value)?;
        self.dirty = true;
        Ok(())
    }

    pub fn reset_settings(&mut self) {
        self.settings.reset();
        self.dirty = true;
    }

    /// Settings grouped by section, ready for the GUI.
    pub fn settings_by_section(
        &self,
        section: Section,
    ) -> Vec<(&'static str, &'static str, &SettingValue)> {
        rongta_settings::defs_in(section)
            .filter_map(|d| self.settings.get(d.id).map(|v| (d.id, d.label, v)))
            .collect()
    }

    fn open(&mut self, backend: &mut dyn Backend) -> Result<Box<dyn Connection>, String> {
        let printer = self
            .selected_printer()
            .cloned()
            .ok_or_else(|| "no printer selected".to_string())?;
        backend.open(&printer)
    }

    pub fn write(&mut self, backend: &mut dyn Backend, data: &[u8]) -> Result<(), String> {
        let mut conn = self.open(backend)?;
        conn.write_all(data)
            .map_err(|e| format!("write failed: {e}"))?;
        self.log.push(LogEntry::sent(format_hex(data)));
        Ok(())
    }

    pub fn send_hex(&mut self, backend: &mut dyn Backend, hex: &str) -> Result<(), String> {
        let data = parse_hex(hex)?;
        self.write(backend, &data)
    }

    pub fn send_text(&mut self, backend: &mut dyn Backend, text: &str) -> Result<(), String> {
        self.write(backend, text.as_bytes())
    }

    pub fn print_test(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let data = self.test_page.encode();
        self.write(backend, &data)
    }

    pub fn initialize(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let mut esc = EscPos::new();
        esc.init();
        self.write(backend, esc.as_bytes())
    }

    pub fn feed_and_cut(
        &mut self,
        backend: &mut dyn Backend,
        feed: u8,
        mode: CutMode,
    ) -> Result<(), String> {
        let mut esc = EscPos::new();
        esc.feed(feed).cut(mode);
        self.write(backend, esc.as_bytes())
    }

    pub fn self_test(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let mut esc = EscPos::new();
        esc.self_test();
        self.write(backend, esc.as_bytes())
    }

    /// Send the configured settings to the printer.
    pub fn apply_settings(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let data = self.settings.to_escpos();
        self.write(backend, &data)
    }

    /// Query all four status registers.
    pub fn query_status(&mut self, backend: &mut dyn Backend) -> Result<StatusReport, String> {
        let mut conn = self.open(backend)?;
        let mut report = StatusReport::default();
        let mut raw = [None; 4];
        for request in 1..=4u8 {
            let mut esc = EscPos::new();
            esc.status_request(request);
            match conn.query(esc.as_bytes(), self.timeout) {
                Ok(answer) if !answer.is_empty() => {
                    raw[(request - 1) as usize] = Some(answer[0]);
                    match request {
                        1 => report.printer = rongta_escpos::PrinterStatus::from_byte(answer[0]),
                        2 => report.offline = rongta_escpos::OfflineStatus::from_byte(answer[0]),
                        3 => report.error = rongta_escpos::ErrorStatus::from_byte(answer[0]),
                        _ => report.paper = rongta_escpos::PaperStatus::from_byte(answer[0]),
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let msg = format!("status request {request} failed: {e}");
                    self.last_error = Some(msg.clone());
                    self.log.push(LogEntry::error(msg));
                }
            }
        }
        self.status = Some(report);
        self.status_raw = Some(raw);
        self.log.push(LogEntry::success(report.summary()));
        Ok(report)
    }

    /// IEEE-1284 identity of the selected printer.
    pub fn identity_lines(&self) -> Vec<(&'static str, String)> {
        let Some(p) = self.selected_printer() else {
            return Vec::new();
        };
        vec![
            ("Port", p.port_name.clone()),
            ("Identity", p.id.to_string()),
            ("VID/PID", format!("{:04X}:{:04X}", p.vid, p.pid)),
            (
                "Manufacturer",
                p.manufacturer.clone().unwrap_or_else(|| "?".into()),
            ),
            ("Model", p.model.clone().unwrap_or_else(|| "?".into())),
            ("Serial", p.serial.clone().unwrap_or_else(|| "?".into())),
            ("USB instance", p.instance.clone()),
            ("Device path", p.path.clone()),
        ]
    }

    /// Short label of a setting for status messages.
    pub fn setting_label(&self, id: &str) -> String {
        def(id)
            .map(|d| format!("{}: {}", d.label, self.settings.display(id)))
            .unwrap_or_else(|| id.to_string())
    }
}

fn format_hex(data: &[u8]) -> String {
    let mut out = String::from("TX ");
    for (i, b) in data.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{b:02X}"));
        if out.len() > 160 {
            out.push_str(" ...");
            break;
        }
    }
    out
}

/// Parse whitespace/comma separated hex bytes.
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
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

/// Settings directory for the current user.
pub fn default_settings_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Path::new(&appdata).join("Rongta");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            return Path::new(&config).join("rongta");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Path::new(&home).join(".config").join("rongta");
        }
    }
    PathBuf::from("rongta")
}

// ---------------------------------------------------------------------------
// Test backend
// ---------------------------------------------------------------------------

/// Backend used by tests: a fixed printer list and an in-memory connection.
#[cfg(test)]
pub struct MockBackend {
    pub printers: Vec<UsbPrinter>,
    pub written: Vec<u8>,
    pub answers: Vec<u8>,
    pub opened: usize,
}

#[cfg(test)]
impl MockBackend {
    pub fn new(printers: Vec<UsbPrinter>) -> Self {
        MockBackend {
            printers,
            written: Vec::new(),
            answers: vec![0x18],
            opened: 0,
        }
    }
}

#[cfg(test)]
struct MockConnection {
    written: Vec<u8>,
    answers: Vec<u8>,
}

#[cfg(test)]
impl Connection for MockConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        self.written.extend_from_slice(data);
        Ok(())
    }
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        self.written.extend_from_slice(data);
        Ok(vec![self.answers.remove(0)])
    }
    fn device_path(&self) -> &str {
        "mock"
    }
}

#[cfg(test)]
impl Backend for MockBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, _printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        self.opened += 1;
        Ok(Box::new(MockConnection {
            written: std::mem::take(&mut self.written),
            answers: self.answers.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::DeviceId;

    fn printer(name: &str) -> UsbPrinter {
        let id = DeviceId::Serial(name.to_string());
        UsbPrinter {
            port_name: id.port_name(),
            id,
            path: format!(
                r"\\?\usb#vid_0dd4&pid_0285#{name}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance: name.to_string(),
            vid: 0x0dd4,
            pid: 0x0285,
            manufacturer: Some("Rongta".into()),
            model: Some("RP80".into()),
            serial: Some(name.to_string()),
        }
    }

    fn app_with_two() -> (App, MockBackend) {
        let dir = std::env::temp_dir().join(format!("rongta-test-{}", std::process::id()));
        let mut app = App::new(dir);
        let mut backend = MockBackend::new(vec![printer("A1"), printer("B2")]);
        app.refresh(&mut backend).unwrap();
        (app, backend)
    }

    #[test]
    fn refresh_keeps_selection_by_port() {
        let (mut app, mut backend) = app_with_two();
        app.select(1);
        let second = app.printers[1].port_name.clone();
        backend.printers.reverse();
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected_printer().unwrap().port_name, second);
    }

    #[test]
    fn test_page_contains_esc_pos() {
        let page = TestPage::default().encode();
        assert_eq!(&page[..2], &[rongta_escpos::ESC, b'@']);
        assert!(page.ends_with(&[0x1D, 0x56, 1]));
    }

    #[test]
    fn settings_are_saved_per_port() {
        let dir = std::env::temp_dir().join(format!("rongta-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        let mut backend = MockBackend::new(vec![printer("A1")]);
        app.refresh(&mut backend).unwrap();
        app.set_setting("density", SettingValue::Number(3)).unwrap();
        app.save_settings().unwrap();
        app.settings.reset();
        app.select(0);
        assert_eq!(app.settings.get_u32("density"), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_profile_applies_to_new_printers() {
        let dir = std::env::temp_dir().join(format!("rongta-default-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        app.set_setting("density", SettingValue::Number(5)).unwrap();
        app.save_default_settings().unwrap();
        let mut backend = MockBackend::new(vec![printer("A1")]);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.settings.get_u32("density"), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn select_without_printer_is_a_noop() {
        let mut app = App::new("/tmp/none");
        app.select(3);
        assert!(app.selected.is_none());
    }

    #[test]
    fn query_status_decodes_four_answers() {
        let (mut app, mut backend) = app_with_two();
        backend.answers = vec![0x18, 0x04, 0x00, 0x60];
        let report = app.query_status(&mut backend).unwrap();
        assert!(report.printer.online);
        assert!(report.offline.cover_open);
        assert!(report.paper.paper_end);
        assert_eq!(
            app.status_raw,
            Some([Some(0x18), Some(0x04), Some(0x00), Some(0x60)])
        );
    }

    #[test]
    fn hex_validation() {
        assert_eq!(parse_hex("1b 40,0a").unwrap(), vec![0x1B, 0x40, 0x0A]);
        assert!(parse_hex("1b4").is_err());
        assert!(parse_hex("zz").is_err());
    }

    #[test]
    fn apply_settings_sends_command_stream() {
        let (mut app, mut backend) = app_with_two();
        app.set_setting("paper_width", SettingValue::Number(58))
            .unwrap();
        app.apply_settings(&mut backend).unwrap();
        assert!(app.log.iter().any(|e| e.kind == LogKind::Sent));
    }
}
