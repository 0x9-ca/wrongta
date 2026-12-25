//! Application state shared by the CLI and the GUI.
//!
//! The original `PrinterTool.exe` mixed dialog code with device access. Here
//! all state changes and printer operations live in [`App`], behind the
//! [`Backend`] trait. The GUI is a thin view over the same object the CLI
//! uses, and tests drive it with [`MockBackend`].

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rongta_escpos::{
    is_status_byte, nv_logo_define, rp332::nv_logo_clear, CutMode, ErrorStatus, EscPos, NvLogo,
    OfflineStatus, PaperStatus, PrinterStatus, StatusReport,
};
use rongta_settings::{def, PrinterSettings, Section, SettingValue};
use rongta_usb::{DeviceLock, Transport, UsbPrinter, DEFAULT_TIMEOUT, PORT_PREFIX};

pub mod backup;
pub mod diagnose;
pub mod elevate;
pub mod emulator;
#[cfg(any(windows, test))]
pub mod installed;
pub mod jobs;
pub mod monitor;
pub mod net;
pub mod printer_props;
pub mod queue;
pub mod report;
pub mod sim;
pub mod spooler;
pub mod user_files;

/// A printer connection as seen by the application.
///
/// A connection returned by [`Backend::open_with_timeout`] has exclusive use
/// of the device (see [`rongta_usb::DeviceLock`]) until it is dropped.
pub trait Connection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String>;
    /// Write `data`, then read one answer, waiting at most `timeout`.
    fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String>;
    fn device_path(&self) -> &str;

    /// Set the timeout used for writes. The default does nothing.
    fn set_timeout(&mut self, _timeout: Duration) {}

    /// Discard input the device sent earlier (late answers to timed-out
    /// requests, automatic status packets) so the next [`query`] reads only
    /// its own answer. Returns the number of bytes discarded. The default
    /// does nothing.
    ///
    /// [`query`]: Connection::query
    fn drain_input(&mut self) -> Result<usize, String> {
        Ok(0)
    }

    /// Connections that wait for stale input must limit the drain to this timeout.
    fn drain_input_with_timeout(&mut self, _timeout: Duration) -> Result<usize, String> {
        self.drain_input()
    }
}

/// Device access used by [`App`]. The real implementation is [`UsbBackend`];
/// tests use `MockBackend`.
pub trait Backend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String>;
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String>;

    /// Open `printer` for one operation, waiting at most `timeout` for the
    /// device to become free and using `timeout` for I/O.
    ///
    /// The default calls [`Backend::open`] and sets the write timeout.
    fn open_with_timeout(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        let mut conn = self.open(printer)?;
        conn.set_timeout(timeout);
        Ok(conn)
    }

    /// Open the printer for the four real-time DLE EOT status requests.
    fn open_for_status(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        self.open_with_timeout(printer, timeout)
    }
}

/// [`Backend`] backed by `rongta-usb`.
///
/// Each connection holds a [`DeviceLock`] to coordinate access among
/// Wrongta programs. Windows printing does not take this lock, so
/// the backend blocks access during active jobs. While a job waits for
/// the printer to recover, only real-time status requests can proceed.
/// A job that starts after the check can still interleave with commands.
/// The backend verifies the selected device's identity while the handle is open.
pub struct UsbBackend;

/// Number of reads [`UsbConnection::drain_input`] issues at most.
const MAX_DRAIN_READS: usize = 32;
/// How long [`UsbConnection::drain_input`] waits for stale input per read.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(20);
/// Read buffer for one answer. Larger than any answer we expect so that a
/// bulk-IN packet never overflows the request.
const ANSWER_BUFFER_LEN: usize = 64;

const LOGO_STATUS_WAIT: Duration = Duration::from_secs(45);
const LOGO_STATUS_PAUSE: Duration = Duration::from_millis(250);

/// A failed logo operation records whether the printer may have received data.
#[derive(Debug, PartialEq, Eq)]
pub enum StoredLogoError {
    NotSent(String),
    /// The write failed after the printer may have received part of the command.
    MayHaveSent(String),
    /// The write completed, but the printer did not confirm its status.
    Unconfirmed(String),
}

impl std::fmt::Display for StoredLogoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent(message) | Self::MayHaveSent(message) | Self::Unconfirmed(message) => {
                f.write_str(message)
            }
        }
    }
}

impl std::error::Error for StoredLogoError {}

struct UsbConnection {
    // Field order matters: the handle is closed before the lock is released.
    conn: rongta_usb::Connection,
    _lock: DeviceLock,
}

impl Connection for UsbConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        let (written, result) = self.conn.write_all_counted(data);
        result.map_err(|e| {
            if written > 0 {
                format!("{e} (after {written} of {} bytes)", data.len())
            } else {
                e.to_string()
            }
        })
    }

    fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
        let mut buf = [0u8; ANSWER_BUFFER_LEN];
        let n = self
            .conn
            .query(data, &mut buf, timeout)
            .map_err(|e| e.to_string())?;
        Ok(buf[..n.min(buf.len())].to_vec())
    }

    fn device_path(&self) -> &str {
        self.conn.device_path()
    }

    fn set_timeout(&mut self, timeout: Duration) {
        self.conn.set_timeout(timeout);
    }

    fn drain_input(&mut self) -> Result<usize, String> {
        self.drain_input_with_timeout(Duration::MAX)
    }

    fn drain_input_with_timeout(&mut self, timeout: Duration) -> Result<usize, String> {
        let mut buf = [0u8; ANSWER_BUFFER_LEN];
        let mut total = 0usize;
        let start = Instant::now();
        for _ in 0..MAX_DRAIN_READS {
            let remaining = timeout.saturating_sub(start.elapsed());
            if remaining < DRAIN_TIMEOUT {
                return Err("The printer did not clear pending input in time.".into());
            }
            match self.conn.read(&mut buf, DRAIN_TIMEOUT) {
                Ok(0) => break,
                Ok(n) => total = total.saturating_add(n),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => break,
                Err(e) => return Err(format!("cannot clear pending input: {e}")),
            }
        }
        Ok(total)
    }
}

impl Backend for UsbBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        rongta_usb::enumerate().map_err(|e| format!("cannot enumerate printers: {e}"))
    }

    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        self.open_with_timeout(printer, DEFAULT_TIMEOUT)
    }

    fn open_with_timeout(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        Self::open_checked(printer, timeout, false)
    }

    fn open_for_status(
        &mut self,
        printer: &UsbPrinter,
        timeout: Duration,
    ) -> Result<Box<dyn Connection>, String> {
        Self::open_checked(printer, timeout, true)
    }
}

impl UsbBackend {
    fn open_checked(
        printer: &UsbPrinter,
        timeout: Duration,
        status_only: bool,
    ) -> Result<Box<dyn Connection>, String> {
        let port = &printer.port_name;
        let lock = DeviceLock::for_printer(printer, timeout).map_err(|e| {
            if e.kind() == io::ErrorKind::TimedOut {
                format!(
                    "{port} is busy because another Wrongta program is using it. Try again when it \
                     has finished."
                )
            } else {
                format!("cannot lock {port}: {e}")
            }
        })?;
        spooler::check_idle(printer, status_only)?;
        let mut conn = rongta_usb::Connection::open_printer(printer)
            .map_err(|e| format!("cannot open {port}: {e}"))?;
        conn.set_timeout(timeout);
        // Check after opening: the handle now pins the device, so a device
        // that still answers with the expected identity at this path is the
        // one the handle refers to.
        let current = rongta_usb::enumerate()
            .map_err(|e| format!("cannot verify the identity of {port}: {e}"))?;
        check_identity(printer, &current)?;
        Ok(Box::new(UsbConnection { conn, _lock: lock }))
    }
}

/// Check that the device enumerated at `expected.path` still has the
/// identity of `expected` (the record cached by the last refresh).
///
/// Interface paths of devices without a USB serial number depend on the
/// USB port, so a different printer plugged into the same port gets the
/// same path. Writing to it would send settings meant for one printer to
/// another.
pub fn check_identity(expected: &UsbPrinter, current: &[UsbPrinter]) -> Result<(), String> {
    let key = rongta_usb::normalize_device_key(&expected.path);
    let found = current
        .iter()
        .find(|p| rongta_usb::normalize_device_key(&p.path) == key)
        .ok_or_else(|| {
            format!(
                "{} is no longer connected; refresh the printer list",
                expected.port_name
            )
        })?;
    if found.id != expected.id || found.port_name != expected.port_name {
        return Err(format!(
            "the device at this USB port is now {} instead of {}; refresh the printer list",
            found.port_name, expected.port_name
        ));
    }
    Ok(())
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
    /// Problems found when the current settings were loaded (values of a
    /// saved profile that were skipped). Front ends should show them.
    pub load_warnings: Vec<String>,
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
            load_warnings: Vec::new(),
        }
    }

    pub fn selected_printer(&self) -> Option<&UsbPrinter> {
        self.selected.and_then(|i| self.printers.get(i))
    }

    /// The selected printer, or an error that says why there is none (and
    /// lists the candidates when several printers are connected).
    pub fn require_printer(&self) -> Result<&UsbPrinter, String> {
        if let Some(p) = self.selected_printer() {
            return Ok(p);
        }
        Err(match self.printers.len() {
            0 => "no printer connected".to_string(),
            1 => format!(
                "no printer selected (connected: {})",
                self.printers[0].port_name
            ),
            n => format!(
                "{n} printers connected, select one of: {}",
                self.printers
                    .iter()
                    .map(|p| p.port_name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        })
    }

    /// True when the settings were changed since they were last loaded or
    /// saved. Front ends should ask before an operation that reloads them
    /// ([`App::select`] of another printer, [`App::try_select`]).
    pub fn has_unsaved_changes(&self) -> bool {
        self.dirty
    }

    /// Re-enumerate printers.
    ///
    /// The current selection is kept by port name, and its settings
    /// (including unsaved edits) are left untouched. When the selected
    /// printer is gone the selection is cleared instead of moving to another
    /// printer. Without a previous selection a printer is selected
    /// automatically only when it is the only one connected and there are
    /// no unsaved edits; with several printers the caller must choose.
    pub fn refresh(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let previous = self.selected_printer().map(|p| p.port_name.clone());
        self.printers = backend.printers()?;
        let count = self.printers.len();
        self.log.push(LogEntry::info(format!(
            "Found {count} printer{}",
            if count == 1 { "" } else { "s" }
        )));
        match previous {
            Some(name) => match self.printers.iter().position(|p| p.port_name == name) {
                // Same printer: keep its settings and any unsaved edits.
                Some(index) => self.selected = Some(index),
                None => {
                    self.selected = None;
                    self.status = None;
                    self.status_raw = None;
                    self.log
                        .push(LogEntry::info(format!("{name} is no longer connected")));
                    if self.dirty {
                        self.log
                            .push(LogEntry::info("Unsaved setting changes were kept"));
                    } else {
                        self.settings = self.default_settings_or_defaults();
                    }
                }
            },
            None => {
                if count == 1 && !self.dirty {
                    self.select(0);
                } else {
                    self.selected = None;
                    if count > 1 {
                        self.log.push(LogEntry::info(format!(
                            "{count} printers connected; select one"
                        )));
                    }
                    if !self.dirty {
                        self.settings = self.default_settings_or_defaults();
                    }
                }
            }
        }
        Ok(())
    }

    /// Select a printer and load its stored settings.
    ///
    /// Selecting the printer that is already selected does nothing, so its
    /// unsaved edits are kept. Selecting another printer discards unsaved
    /// edits; use [`App::try_select`] or check [`App::has_unsaved_changes`]
    /// first to avoid that.
    pub fn select(&mut self, index: usize) {
        if index >= self.printers.len() || self.selected == Some(index) {
            return;
        }
        self.selected = Some(index);
        self.status = None;
        self.status_raw = None;
        let port = self.printers[index].port_name.clone();
        let profile = self
            .load_profile(&port)
            .or_else(|| self.load_default_profile());
        self.settings = match profile {
            Some(profile) => self.take_profile(profile),
            None => {
                self.load_warnings.clear();
                PrinterSettings::default()
            }
        };
        self.dirty = false;
    }

    /// Use a loaded profile: record (and log) its warnings and return its
    /// settings.
    pub fn take_profile(&mut self, profile: Profile) -> PrinterSettings {
        for warning in &profile.warnings {
            self.log.push(LogEntry::error(warning.clone()));
        }
        self.load_warnings = profile.warnings;
        profile.settings
    }

    /// Like [`App::select`], but refuses to discard unsaved edits.
    pub fn try_select(&mut self, index: usize) -> Result<(), String> {
        if index >= self.printers.len() {
            return Err(format!("no printer with index {index}"));
        }
        if self.dirty && self.selected != Some(index) {
            return Err("the settings have unsaved changes; save or reset them first".into());
        }
        self.select(index);
        Ok(())
    }

    /// Path of the settings file for a port.
    pub fn settings_path(&self, port: &str) -> PathBuf {
        self.settings_dir.join(settings_file_name(port))
    }

    /// The saved profile of `port` (see [`load_port_profile`]); the legacy
    /// file of the connected printer with this port name is also tried.
    pub fn load_profile(&self, port: &str) -> Option<Profile> {
        let printer = self.printers.iter().find(|p| p.port_name == port);
        load_port_profile(&self.settings_dir, port, printer)
    }

    /// The saved settings of `port`, if any (problems are ignored; use
    /// [`App::load_profile`] to see them).
    pub fn load_settings_for(&self, port: &str) -> Option<PrinterSettings> {
        self.load_profile(port).map(|p| p.settings)
    }

    /// Profile used when no printer (or no per-port profile) is available.
    pub fn default_profile_path(&self) -> PathBuf {
        self.settings_dir.join("default.ini")
    }

    pub fn load_default_profile(&self) -> Option<Profile> {
        read_profile(&self.default_profile_path())
    }

    pub fn load_default_settings(&self) -> Option<PrinterSettings> {
        self.load_default_profile().map(|p| p.settings)
    }

    /// The default profile, or the built-in defaults; records its warnings.
    fn default_settings_or_defaults(&mut self) -> PrinterSettings {
        match self.load_default_profile() {
            Some(profile) => self.take_profile(profile),
            None => {
                self.load_warnings.clear();
                PrinterSettings::default()
            }
        }
    }

    /// Port registry values (edited on the property page) that should be
    /// laid over this user's saved settings of `port`: those that changed
    /// since this user last saved the port's settings (see
    /// [`registry_overrides`]). Without a saved profile of its own, every
    /// stored value is used.
    pub fn registry_overrides(&self, port: &str, current: &RegistryValues) -> RegistryValues {
        port_registry_overrides(&self.settings_dir, port, current)
    }

    /// Remember the port registry values as they are after this user saved
    /// the settings of `port`, so later loads can tell the user's own
    /// changes from changes made on the property page.
    pub fn record_registry_snapshot(
        &self,
        port: &str,
        current: &RegistryValues,
    ) -> Result<(), String> {
        save_registry_snapshot(&self.settings_dir, port, current)
    }

    pub fn save_default_settings(&mut self) -> Result<(), String> {
        let path = self.default_profile_path();
        write_settings_file(&self.settings_dir, &path, self.settings.to_ini())?;
        self.log.push(LogEntry::success(format!(
            "Saved default profile to {}",
            path.display()
        )));
        Ok(())
    }

    /// Persist the current settings for the selected printer.
    pub fn save_settings(&mut self) -> Result<(), String> {
        let port = self.require_printer()?.port_name.clone();
        let path = self.settings_path(&port);
        write_settings_file(&self.settings_dir, &path, self.settings.to_ini())?;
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

    /// Open the selected printer for one operation. The connection holds
    /// the device lock until it is dropped and uses [`App::timeout`] for
    /// the lock wait, writes and reads.
    fn open(&mut self, backend: &mut dyn Backend) -> Result<Box<dyn Connection>, String> {
        let printer = self.require_printer()?.clone();
        backend.open_with_timeout(&printer, self.timeout)
    }

    pub fn write(&mut self, backend: &mut dyn Backend, data: &[u8]) -> Result<(), String> {
        // 1F 77 is Wi-Fi on other models and "76 mm paper mode" on the RP332.
        rongta_escpos::rp332::check_frame(data).map_err(|e| e.to_string())?;
        let mut conn = self.open(backend)?;
        conn.write_all(data)
            .map_err(|e| format!("write failed: {e}"))?;
        self.log.push(LogEntry::sent(format_hex(data)));
        Ok(())
    }

    /// Replace all stored logos on the selected printer.
    pub fn define_stored_logos(
        &mut self,
        backend: &mut dyn Backend,
        logos: &[NvLogo],
    ) -> Result<(), StoredLogoError> {
        let command = nv_logo_define(logos).map_err(|e| StoredLogoError::NotSent(e.to_string()))?;
        self.send_stored_logos(
            backend,
            &command,
            logos.len(),
            LOGO_STATUS_WAIT,
            LOGO_STATUS_PAUSE,
        )
    }

    /// Clear the stored logos by replacing them with one blank image.
    pub fn clear_stored_logos(&mut self, backend: &mut dyn Backend) -> Result<(), StoredLogoError> {
        self.send_stored_logos(
            backend,
            &nv_logo_clear(),
            0,
            LOGO_STATUS_WAIT,
            LOGO_STATUS_PAUSE,
        )
    }

    fn send_stored_logos(
        &mut self,
        backend: &mut dyn Backend,
        command: &[u8],
        count: usize,
        wait: Duration,
        pause: Duration,
    ) -> Result<(), StoredLogoError> {
        let printer = self.require_printer().map_err(StoredLogoError::NotSent)?;
        let mut conn = backend
            .open_with_timeout(printer, self.timeout)
            .map_err(StoredLogoError::NotSent)?;
        const NOT_READY: &str = "The printer is not ready, so nothing was sent.";
        let status = logo_readiness(conn.as_mut(), self.timeout, pause)
            .map_err(|cause| StoredLogoError::NotSent(format!("{NOT_READY} {cause}")))?;
        if !PrinterStatus::from_byte(status).online {
            return Err(StoredLogoError::NotSent(format!(
                "{NOT_READY} The printer is offline."
            )));
        }

        // Allow a longer write timeout because Rongta's RP80 command set says
        // the printer stays busy while storing images and may restart afterward.
        // The command set gives no duration, and none was measured on the RP332.
        conn.set_timeout(self.timeout.max(Duration::from_secs(30)));
        // ESC @ clears any buffered text so FS q starts at the beginning of a line.
        let mut esc = EscPos::new();
        esc.init().raw(command);
        let bytes = esc.len();
        let description = match count {
            0 => format!("the clear command with 1 blank logo ({bytes} bytes)"),
            1 => format!("the upload command for 1 logo ({bytes} bytes)"),
            _ => format!("the upload command for {count} logos ({bytes} bytes)"),
        };
        // Pass the complete command in one request because Windows print jobs
        // bypass the device lock and could supply image data between writes.
        // rongta-usb issues another request only if Windows reports success
        // for fewer bytes than requested. No such case is known.
        if let Err(cause) = conn.write_all(esc.as_bytes()) {
            self.log.push(LogEntry::error(format!(
                "The write failed while sending {description}."
            )));
            let message = if count == 0 {
                "The clear command was interrupted, so the stored logos may be incomplete and the printer may still be waiting for image data. Switch the printer off and on before anything is printed, then clear the logos again."
            } else {
                "The upload was interrupted, so the stored logos may be incomplete and the printer may still be waiting for image data. Switch the printer off and on before anything is printed, then upload the logos again."
            };
            return Err(StoredLogoError::MayHaveSent(format!("{message} {cause}")));
        }
        let result = wait_for_logo_status(backend, printer, conn, wait, pause);
        self.log
            .push(LogEntry::sent(format!("Sent {description}.")));
        result.map_err(StoredLogoError::Unconfirmed)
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

    /// Send the profile mode settings without resetting queue modes or
    /// triggering physical actions. Configuration groups require a separate
    /// call to [`App::apply_group`].
    pub fn apply_settings(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let data = self.settings.to_escpos();
        self.write(backend, &data)
    }

    /// Send one Rongta configuration group ([`ConfigGroup`]) from the
    /// current settings: every frame is built and checked before the first
    /// one is written, then each frame is one write, 100 ms apart (Rongta's
    /// tool waits 100 ms after each write). Only on an explicit user action.
    pub fn apply_group(
        &mut self,
        backend: &mut dyn Backend,
        group: rongta_settings::ConfigGroup,
    ) -> Result<(), String> {
        let frames = self.settings.group_frames(group)?;
        for f in &frames {
            rongta_escpos::rp332::check_frame(f).map_err(|e| e.to_string())?;
        }
        let mut conn = self.open(backend)?;
        for (i, f) in frames.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            conn.write_all(f)
                .map_err(|e| format!("write failed: {e}"))?;
            self.log.push(LogEntry::sent(format_hex(f)));
        }
        Ok(())
    }

    /// Print the NV logo stored in `slot` with `FS p n 0`, then feed and cut.
    /// The slot must be between 1 and 64 inclusive. On the RP332, `ESC @`
    /// clears the buffer first because `FS p` requires the start of a line.
    pub fn print_stored_logo(
        &mut self,
        backend: &mut dyn Backend,
        slot: u32,
    ) -> Result<(), String> {
        let n = u8::try_from(slot)
            .ok()
            .filter(|n| (1..=64).contains(n))
            .ok_or_else(|| "choose a logo slot from 1 to 64 first".to_string())?;
        let mut esc = EscPos::new();
        esc.init();
        esc.nv_image(n, 0).map_err(|e| e.to_string())?;
        esc.feed_lines(4).cut(CutMode::Partial);
        self.write(backend, esc.as_bytes())
    }

    /// Ask for the cutter count and mileage (`1F 1B 1F 19 00 02`). The
    /// reply layout was not traced, so the raw answer is logged as hex.
    pub fn query_cutter_counter(&mut self, backend: &mut dyn Backend) -> Result<Vec<u8>, String> {
        let frame = rongta_escpos::rp332::cutter_counter_query();
        let mut conn = self.open(backend)?;
        let _ = conn.drain_input();
        let reply = conn
            .query(&frame, self.timeout)
            .map_err(|e| format!("query failed: {e}"))?;
        self.log.push(LogEntry::sent(format_hex(&frame)));
        self.log.push(LogEntry::received(format_hex(&reply)));
        Ok(reply)
    }

    /// Query all four status registers.
    ///
    /// Each request is sent after discarding pending input, and its answer
    /// must be exactly one byte with the fixed bit pattern of a `DLE EOT`
    /// answer; anything else is retried once. The raw bytes that were
    /// received are kept in [`App::status_raw`]. The decoded report is
    /// stored and returned only when all four registers answered.
    pub fn query_status(&mut self, backend: &mut dyn Backend) -> Result<StatusReport, String> {
        let mut conn = backend.open_for_status(self.require_printer()?, self.timeout)?;
        let mut report = StatusReport::default();
        let mut raw = [None; 4];
        let mut failures = Vec::new();
        for request in 1..=4u8 {
            match query_status_register(conn.as_mut(), request, self.timeout) {
                Ok(byte) => {
                    raw[usize::from(request - 1)] = Some(byte);
                    // `query_status_register` validated the fixed bits, so
                    // the `parse` constructors cannot fail here.
                    match request {
                        1 => report.printer = PrinterStatus::parse(byte).unwrap_or_default(),
                        2 => report.offline = OfflineStatus::parse(byte).unwrap_or_default(),
                        3 => report.error = ErrorStatus::parse(byte).unwrap_or_default(),
                        _ => report.paper = PaperStatus::parse(byte).unwrap_or_default(),
                    }
                }
                Err(e) => {
                    let msg = format!("status request {request} failed: {e}");
                    self.log.push(LogEntry::error(msg.clone()));
                    failures.push(msg);
                }
            }
        }
        self.status_raw = Some(raw);
        if !failures.is_empty() {
            self.status = None;
            let msg = failures.join("; ");
            self.last_error = Some(msg.clone());
            return Err(msg);
        }
        self.status = Some(report);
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

pub fn format_hex(data: &[u8]) -> String {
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

/// How often one status register is requested before giving up on an
/// invalid answer.
const STATUS_ATTEMPTS: usize = 2;

fn logo_readiness(
    conn: &mut dyn Connection,
    timeout: Duration,
    pause: Duration,
) -> Result<u8, String> {
    // An RP332 once missed the first request and answered the next.
    // Repeating DLE EOT 1 is safe because it reads status without changing the printer.
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 && !pause.is_zero() {
            std::thread::sleep(pause);
        }
        let start = Instant::now();
        let result = conn.drain_input_with_timeout(timeout).and_then(|_| {
            // Reserve half the remaining time for the read. Short writes can
            // require a separate write timeout for each of the three bytes.
            let read_timeout = timeout.saturating_sub(start.elapsed()) / 2;
            let write_timeout = read_timeout / 3;
            if write_timeout < Duration::from_millis(1) {
                return Err("The status request timed out.".into());
            }
            conn.set_timeout(write_timeout);
            conn.query(&[0x10, 0x04, 1], read_timeout)
        });
        match result.and_then(|answer| validate_status_answer(&answer)) {
            Ok(status) => return Ok(status),
            Err(cause) => last = cause,
        }
    }
    Err(last)
}

fn wait_for_logo_status(
    backend: &mut dyn Backend,
    printer: &UsbPrinter,
    connection: Box<dyn Connection>,
    wait: Duration,
    pause: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    let remaining = || wait.saturating_sub(start.elapsed());
    let mut connection = Some(connection);
    let mut last_cause = None;
    while !remaining().is_zero() {
        // A restart can invalidate the handle. Release it before taking the
        // lock again and verify the original identity even if the port is reused.
        if connection.is_none() {
            let identity = backend
                .printers()
                .and_then(|current| check_identity(printer, &current));
            match identity {
                Err(cause) => last_cause = Some(cause),
                Ok(()) if remaining().is_zero() => break,
                Ok(()) => match backend
                    .open_with_timeout(printer, remaining().min(Duration::from_secs(1)))
                {
                    Ok(conn) => connection = Some(conn),
                    Err(cause) => last_cause = Some(cause),
                },
            }
        }
        if remaining() < Duration::from_millis(2) {
            break;
        }
        if let Some(conn) = connection.as_mut() {
            let answer = conn.drain_input().and_then(|_| {
                // The query uses separate timeouts for its write and read.
                let timeout = (remaining() / 2).min(Duration::from_secs(1));
                if timeout < Duration::from_millis(1) {
                    return Ok(None);
                }
                conn.set_timeout(timeout);
                conn.query(&[0x10, 0x04, 1], timeout).map(Some)
            });
            match answer {
                Ok(None) => break,
                Ok(Some(bytes)) => match validate_status_answer(&bytes) {
                    Ok(_) if remaining().is_zero() => break,
                    Ok(_) => return Ok(()),
                    Err(cause) => last_cause = Some(cause),
                },
                Err(cause) => {
                    last_cause = Some(cause);
                    connection = None;
                }
            }
        }
        std::thread::sleep(pause.min(remaining()));
    }
    let message = "The command was sent and the printer has not answered since. Check its power, then print a logo.";
    Err(match last_cause {
        Some(cause) => format!("{message} {cause}"),
        None => message.into(),
    })
}

/// Send `DLE EOT request` and return the validated answer byte.
fn query_status_register(
    conn: &mut dyn Connection,
    request: u8,
    timeout: Duration,
) -> Result<u8, String> {
    let mut esc = EscPos::new();
    esc.status_request(request);
    let mut last = String::new();
    for _ in 0..STATUS_ATTEMPTS {
        // A late answer to an earlier, timed-out request or an automatic
        // status packet would otherwise be read as this request's answer.
        conn.drain_input()?;
        let answer = conn.query(esc.as_bytes(), timeout)?;
        match validate_status_answer(&answer) {
            Ok(byte) => return Ok(byte),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// A `DLE EOT` answer is exactly one byte with the fixed status bits.
fn validate_status_answer(answer: &[u8]) -> Result<u8, String> {
    match answer {
        [] => Err("no answer".into()),
        [b] if is_status_byte(*b) => Ok(*b),
        [b] => Err(format!("invalid status answer {b:02X}")),
        _ => Err(format!(
            "invalid status answer: {} bytes ({})",
            answer.len(),
            hex_list(answer)
        )),
    }
}

fn hex_list(data: &[u8]) -> String {
    data.iter()
        .take(16)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parse whitespace/comma separated hex bytes, e.g. `"1b 40,0a"` or
/// `"1B400A"`.
///
/// Only ASCII hex digits are accepted (no signs, no `0x` prefixes); every
/// byte is two digits.
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let mut digits = Vec::with_capacity(s.len());
    for (pos, c) in s.chars().enumerate() {
        if c.is_whitespace() || c == ',' {
            continue;
        }
        // `to_digit(16)` accepts only ASCII 0-9, a-f and A-F.
        let digit = c
            .to_digit(16)
            .ok_or_else(|| format!("invalid hex digit {c:?} at position {}", pos + 1))?;
        // A hex digit is < 16, so it fits in a u8.
        digits.push(digit as u8);
    }
    if digits.len() % 2 != 0 {
        return Err("hex input must have an even number of digits".into());
    }
    Ok(digits
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[hi, lo]| (hi << 4) | lo)
        .collect())
}

/// Longest readable part of a settings file name.
const MAX_READABLE_NAME: usize = 96;

/// Prefix of settings file names for `RongtaUSB PORT:` port names.
const FILE_PORT_PREFIX: &str = "RongtaUSB_PORT_";

/// File name (without directory) of the settings file for a port.
///
/// Distinct port names always give distinct file names, also on
/// case-insensitive file systems: a port whose token consists only of
/// upper-case letters, digits, `-` and `.` maps to
/// `RongtaUSB_PORT_<token>.ini` (the historical name); any other port name
/// maps to a readable, bounded prefix followed by `~` and a 64-bit hash of
/// the exact port name.
pub fn settings_file_name(port: &str) -> String {
    if let Some(token) = port.strip_prefix(PORT_PREFIX) {
        let plain = !token.is_empty()
            && token.len() <= MAX_READABLE_NAME
            && token
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
        if plain {
            return format!("{FILE_PORT_PREFIX}{token}.ini");
        }
    }
    let readable: String = legacy_safe_name(port)
        .chars()
        .take(MAX_READABLE_NAME)
        .collect();
    format!("{readable}~{:016x}.ini", fnv1a64(port.as_bytes()))
}

/// The file-name mapping used by earlier versions (not injective).
fn legacy_safe_name(port: &str) -> String {
    port.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Name an earlier version used for the settings of `port`, when reading it
/// cannot pick up another port's file.
///
/// Earlier versions wrote `<port with [^A-Za-z0-9-.] replaced by _>.ini`.
/// They only ever created `ID-<USB instance>` ports (with `&` written as
/// `_`; they never obtained serial numbers), so only `ID-` tokens have a
/// legacy file:
///
/// * a token with `&` maps to a name with `_`, which no current file name
///   has (current names use `[A-Z0-9-.]` or end in a `~` hash), so it cannot
///   be another port's current file;
/// * NTFS compares names case-insensitively, but USB instance paths are
///   case-insensitive too, so ports whose tokens differ only in case name
///   the same device;
/// * a token with `_` is ambiguous (`5&2&0` and `5_2_0` both became
///   `5_2_0`) and gets no fallback.
fn legacy_settings_file_name(port: &str) -> Option<String> {
    let token = port.strip_prefix(PORT_PREFIX)?;
    let instance = token.strip_prefix("ID-")?;
    let unambiguous = !instance.is_empty()
        && instance
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'&'));
    unambiguous.then(|| format!("{}.ini", legacy_safe_name(port)))
}

/// A saved settings profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub settings: PrinterSettings,
    /// The file it was read from.
    pub path: PathBuf,
    /// Lines of the file that could not be used (they keep their default).
    pub warnings: Vec<String>,
}

/// Read a profile file. `None` when it does not exist; a file that cannot
/// be read gives the defaults and a warning, and values that no longer
/// validate are skipped with a warning each (see
/// [`PrinterSettings::from_ini_lenient`]), so an old profile is never
/// silently replaced by the defaults.
pub fn read_profile(path: &Path) -> Option<Profile> {
    let (settings, warnings) = match std::fs::read_to_string(path) {
        Ok(text) => {
            let (settings, problems) = PrinterSettings::from_ini_lenient(&text);
            let warnings = problems
                .into_iter()
                .map(|p| format!("{}: {p}; that value was not loaded", path.display()))
                .collect();
            (settings, warnings)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => (
            PrinterSettings::default(),
            vec![format!(
                "cannot read {}: {e}; using the default settings",
                path.display()
            )],
        ),
    };
    Some(Profile {
        settings,
        path: path.to_path_buf(),
        warnings,
    })
}

/// Load the saved profile of `port` from `settings_dir`.
///
/// Tries the current file name, then the name earlier versions used for
/// this port (when unambiguous), then, for a connected `printer`, the name
/// earlier versions used for its USB instance (they named every port after
/// it). Returns `None` when there is no file.
pub fn load_port_profile(
    settings_dir: &Path,
    port: &str,
    printer: Option<&UsbPrinter>,
) -> Option<Profile> {
    let current = settings_file_name(port);
    let mut names = vec![current.clone()];
    names.extend(legacy_settings_file_name(port));
    if let Some(printer) = printer {
        // The instance is known here, so the old name is not ambiguous.
        names.push(format!(
            "{}.ini",
            legacy_safe_name(&printer.legacy_port_name())
        ));
    }
    let mut tried = Vec::new();
    for name in names {
        if tried.contains(&name) {
            continue;
        }
        if let Some(profile) = read_profile(&settings_dir.join(&name)) {
            return Some(profile);
        }
        tried.push(name);
    }
    None
}

/// Load the saved settings of `port` (see [`load_port_profile`]), ignoring
/// any problems.
pub fn load_port_settings(settings_dir: &Path, port: &str) -> Option<PrinterSettings> {
    load_port_profile(settings_dir, port, None).map(|p| p.settings)
}

/// The settings shown for `port` by a page outside the app (the printer
/// property page): its saved profile, else the default profile, else the
/// built-in defaults, with the warnings of the file that was read.
pub fn port_settings_or_defaults(settings_dir: &Path, port: &str) -> (PrinterSettings, Vec<String>) {
    match load_port_profile(settings_dir, port, None)
        .or_else(|| read_profile(&settings_dir.join("default.ini")))
    {
        Some(profile) => (profile.settings, profile.warnings),
        None => (PrinterSettings::default(), Vec::new()),
    }
}

/// Store one setting of `port` in this user's profile, the same file the
/// app saves (`settings_file_name(port)` in `settings_dir`). The rest of
/// the profile is kept: it starts from [`port_settings_or_defaults`].
///
/// Refused, with nothing written: an invalid port name or value, a secret
/// setting (never stored from outside the app), a setting kept in the
/// Windows queue or an action, and a profile that could not be read whole
/// (rewriting it would drop the values that were not loaded). Ordinary saves
/// rename a temporary file over the old one. Reduced rights require a direct write.
/// Returns the path written.
pub fn save_port_setting(
    settings_dir: &Path,
    port: &str,
    id: &str,
    text: &str,
) -> Result<PathBuf, String> {
    // The page passes names it validated. Checked again here: a printer
    // port name, no path separators or control characters (the file name
    // is built from it, see settings_file_name).
    let token_ok = port.strip_prefix(PORT_PREFIX).is_some_and(|token| {
        !token.is_empty()
            && token.len() <= 200
            && !token.chars().any(|c| c.is_control() || matches!(c, '\\' | '/'))
    });
    if !token_ok {
        return Err(format!("{port:?} is not a printer port name"));
    }
    let def = rongta_settings::def(id).ok_or_else(|| format!("unknown setting {id:?}"))?;
    if def.is_secret() {
        return Err(format!(
            "{id} is secret and is only stored from the Wrongta app"
        ));
    }
    if def.in_queue() || rongta_settings::is_action(id) {
        return Err(format!(
            "{id} is not a stored setting: change it in the Wrongta app"
        ));
    }
    let value = rongta_settings::parse_value(id, text)?;
    let (mut settings, warnings) = port_settings_or_defaults(settings_dir, port);
    if let Some(first) = warnings.first() {
        return Err(format!(
            "the saved settings could not be read whole ({first}); open the Wrongta app to fix them first"
        ));
    }
    settings.set(id, value)?;
    let path = settings_dir.join(settings_file_name(port));
    let tmp = settings_dir.join(format!(
        "{}.tmp-{}",
        settings_file_name(port),
        std::process::id()
    ));
    user_files::write(
        settings_dir,
        &path,
        &settings.to_ini(),
        user_files::WriteMode::Replace {
            temporary: &tmp,
            remove_on_failure: true,
        },
    )?;
    Ok(path)
}

/// Port registry values: setting id -> canonical text.
pub type RegistryValues = BTreeMap<String, String>;

/// File (next to the port's settings file) that holds the port registry
/// values as they were when this user last saved the port's settings.
pub fn registry_snapshot_path(settings_dir: &Path, port: &str) -> PathBuf {
    settings_dir.join(format!("{}.lastsync", settings_file_name(port)))
}

/// Read the registry snapshot of `port` (`None` when there is none or it
/// cannot be read).
pub fn load_registry_snapshot(settings_dir: &Path, port: &str) -> Option<RegistryValues> {
    let text = std::fs::read_to_string(registry_snapshot_path(settings_dir, port)).ok()?;
    let mut values = RegistryValues::new();
    for line in text.lines().filter(|l| !l.is_empty()) {
        let (id, value) = line.split_once('=')?;
        values.insert(id.to_string(), value.to_string());
    }
    Some(values)
}

/// Store the registry snapshot of `port`. Values with line breaks cannot
/// be stored (canonical registry values never have any) and are left out.
pub fn save_registry_snapshot(
    settings_dir: &Path,
    port: &str,
    values: &RegistryValues,
) -> Result<(), String> {
    let text: String = values
        .iter()
        .filter(|(id, value)| !id.contains(['=', '\n', '\r']) && !value.contains(['\n', '\r']))
        .map(|(id, value)| format!("{id}={value}\n"))
        .collect();
    let path = registry_snapshot_path(settings_dir, port);
    write_settings_file(settings_dir, &path, text)
}

fn write_settings_file(dir: &Path, path: &Path, text: String) -> Result<(), String> {
    user_files::write(dir, path, &text, user_files::WriteMode::Direct).map_err(String::from)
}

/// [`registry_overrides`] for `port` with the snapshot saved in
/// `settings_dir`. The snapshot only counts while the port has a profile
/// file of its own (it describes what that file was saved against).
pub fn port_registry_overrides(
    settings_dir: &Path,
    port: &str,
    current: &RegistryValues,
) -> RegistryValues {
    let own_profile = settings_dir.join(settings_file_name(port)).is_file();
    let snapshot = own_profile
        .then(|| load_registry_snapshot(settings_dir, port))
        .flatten();
    registry_overrides(current, snapshot.as_ref())
}

/// Port registry values to lay over a user's saved settings.
///
/// The registry is edited by administrators on the printer's property page;
/// a user without administrator rights can change their own settings but
/// not the registry. So a registry value wins only when it changed since
/// the user last saved (it differs from `snapshot`), or when there is no
/// snapshot (the user never saved this port, or did so with an earlier
/// version). A value the user changed and could not write to the registry
/// therefore stays the user's value instead of reverting on the next load.
pub fn registry_overrides(
    current: &RegistryValues,
    snapshot: Option<&RegistryValues>,
) -> RegistryValues {
    current
        .iter()
        .filter(|(id, value)| snapshot.is_none_or(|s| s.get(*id) != Some(*value)))
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect()
}

/// 64-bit FNV-1a: stable across Rust versions and platforms, which matters
/// because the result is part of persisted file names.
fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME))
}

/// Settings directory for the current user.
pub fn default_settings_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Path::new(&appdata).join("Wrongta");
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
            return Path::new(&config).join("wrongta");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return Path::new(&home).join(".config").join("wrongta");
        }
    }
    PathBuf::from("wrongta")
}

// ---------------------------------------------------------------------------
// Test backend
// ---------------------------------------------------------------------------

/// What the mock device saw and will answer.
#[cfg(test)]
#[derive(Default)]
struct MockDevice {
    writes: usize,
    fail_write: bool,
    disconnect_after_write: bool,
    busy: bool,
    busy_after_write: bool,
    written: Vec<u8>,
    /// Answers returned by successive queries.
    answers: std::collections::VecDeque<Option<Vec<u8>>>,
    /// Stale input returned by the next drain.
    pending: usize,
    drains: usize,
    timeouts: Vec<Duration>,
}

/// Backend used by tests: a fixed printer list and an in-memory device.
#[cfg(test)]
pub struct MockBackend {
    pub printers: Vec<UsbPrinter>,
    pub opened: usize,
    device: std::rc::Rc<std::cell::RefCell<MockDevice>>,
}

#[cfg(test)]
impl MockBackend {
    pub fn new(printers: Vec<UsbPrinter>) -> Self {
        MockBackend {
            printers,
            opened: 0,
            device: Default::default(),
        }
    }

    fn answer(&self, bytes: &[u8]) {
        self.device
            .borrow_mut()
            .answers
            .push_back(Some(bytes.to_vec()));
    }

    fn written(&self) -> Vec<u8> {
        self.device.borrow().written.clone()
    }
}

#[cfg(test)]
struct MockConnection {
    device: std::rc::Rc<std::cell::RefCell<MockDevice>>,
}

#[cfg(test)]
impl Connection for MockConnection {
    fn write_all(&mut self, data: &[u8]) -> Result<(), String> {
        let mut dev = self.device.borrow_mut();
        dev.writes += 1;
        if dev.busy_after_write {
            dev.busy = true;
        }
        if dev.fail_write {
            return Err("The device disconnected.".into());
        }
        dev.written.extend_from_slice(data);
        Ok(())
    }
    fn query(&mut self, data: &[u8], timeout: Duration) -> Result<Vec<u8>, String> {
        let mut dev = self.device.borrow_mut();
        dev.written.extend_from_slice(data);
        dev.timeouts.push(timeout);
        if dev.writes > 0 && std::mem::take(&mut dev.disconnect_after_write) {
            return Err("The device disconnected.".into());
        }
        dev.answers
            .pop_front()
            .flatten()
            .ok_or_else(|| "timed out reading from printer".to_string())
    }
    fn device_path(&self) -> &str {
        "mock"
    }
    fn set_timeout(&mut self, timeout: Duration) {
        self.device.borrow_mut().timeouts.push(timeout);
    }
    fn drain_input(&mut self) -> Result<usize, String> {
        let mut dev = self.device.borrow_mut();
        dev.drains += 1;
        Ok(std::mem::take(&mut dev.pending))
    }
}

#[cfg(test)]
impl Backend for MockBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, _printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        self.opened += 1;
        if self.device.borrow().busy {
            return Err("The print queue is busy.".into());
        }
        Ok(Box::new(MockConnection {
            device: self.device.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::{DeviceId, Ieee1284Id};

    /// What an idle, healthy printer answers to every `DLE EOT n`.
    const HEALTHY: u8 = 0x12;

    fn printer_at(serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("MFG:Rongta;MDL:RP80;SN:{s};")));
        UsbPrinter::new(
            format!(
                r"\\?\usb#vid_0dd4&pid_0285#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance.to_string(),
            0x0dd4,
            0x0285,
            id.as_ref(),
        )
    }

    fn printer(name: &str) -> UsbPrinter {
        printer_at(Some(name), name)
    }

    /// Two stored number settings (not secret, not in the queue, no action)
    /// and a valid value of each that differs from its default.
    fn two_stored_numbers() -> Vec<(&'static str, String)> {
        rongta_settings::SETTING_DEFS
            .iter()
            .filter(|d| !d.is_secret() && !d.in_queue() && !rongta_settings::is_action(d.id))
            .filter_map(|d| match d.kind {
                rongta_settings::Kind::Number { min, max, .. } if max > min => {
                    let v = if d.default == min.to_string() { min + 1 } else { min };
                    Some((d.id, v.to_string()))
                }
                _ => None,
            })
            .take(2)
            .collect()
    }

    #[test]
    fn a_page_save_changes_one_value_of_the_users_profile_only() {
        let dir = temp_dir("page-save");
        let port = "RongtaUSB PORT:SN-GD100000000000001";
        let ids = two_stored_numbers();
        assert_eq!(ids.len(), 2, "{ids:?}");
        let (a, a_val) = (ids[0].0, ids[0].1.as_str());
        let (b, b_val) = (ids[1].0, ids[1].1.as_str());
        let parsed = |id: &str, v: &str| rongta_settings::parse_value(id, v).unwrap();
        // No profile of the port yet: the default profile is the base.
        std::fs::create_dir_all(&dir).unwrap();
        let mut base = PrinterSettings::default();
        base.set(a, parsed(a, a_val)).unwrap();
        std::fs::write(dir.join("default.ini"), base.to_ini()).unwrap();
        let path = save_port_setting(&dir, port, b, b_val).unwrap();
        assert_eq!(path, dir.join(settings_file_name(port)));
        let saved = load_port_settings(&dir, port).unwrap();
        assert_eq!(saved.get(b), Some(&parsed(b, b_val)));
        assert_eq!(saved.get(a), Some(&parsed(a, a_val)));
        // The default profile is not touched.
        assert_eq!(read_profile(&dir.join("default.ini")).unwrap().settings, base);
        // A second save keeps the first one.
        let a_default = rongta_settings::def(a).unwrap().default;
        save_port_setting(&dir, port, a, a_default).unwrap();
        let saved = load_port_settings(&dir, port).unwrap();
        assert_eq!(saved.get(b), Some(&parsed(b, b_val)));
        assert_eq!(saved.get(a), Some(&parsed(a, a_default)));
        // No temporary file is left.
        let left = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(left, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn a_page_save_refuses_what_it_must_not_store() {
        let dir = temp_dir("page-refuse");
        let port = "RongtaUSB PORT:SN-GD100000000000001";
        let secret = rongta_settings::SETTING_DEFS.iter().find(|d| d.is_secret()).unwrap();
        let queued = rongta_settings::SETTING_DEFS.iter().find(|d| d.in_queue()).unwrap();
        for (p, id, value) in [
            ("USB001", "density", "3"),
            ("RongtaUSB PORT:..\\evil", "density", "3"),
            ("RongtaUSB PORT:", "density", "3"),
            (port, secret.id, "x"),
            (port, queued.id, queued.default),
            (port, "no_such_setting", "1"),
            (port, "density", "not a number"),
        ] {
            assert!(save_port_setting(&dir, p, id, value).is_err(), "{p} {id} {value}");
        }
        // Nothing was written by the refusals.
        assert!(!dir.exists() || std::fs::read_dir(&dir).unwrap().next().is_none());
        // A profile with a line that does not load is never rewritten.
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(settings_file_name(port));
        let broken = format!("{}\n[base]\ndensity=not-a-density\n", rongta_settings::ini::FORMAT_MARKER);
        std::fs::write(&file, &broken).unwrap();
        assert!(!port_settings_or_defaults(&dir, port).1.is_empty(), "the broken line must warn");
        assert!(save_port_setting(&dir, port, "density", "3").is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rongta-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn app_with_two(tag: &str) -> (App, MockBackend) {
        let mut app = App::new(temp_dir(tag));
        let mut backend = MockBackend::new(vec![printer("A1"), printer("B2")]);
        app.refresh(&mut backend).unwrap();
        (app, backend)
    }

    fn app_with_one(tag: &str) -> (App, MockBackend) {
        let mut app = App::new(temp_dir(tag));
        let mut backend = MockBackend::new(vec![printer("A1")]);
        app.refresh(&mut backend).unwrap();
        (app, backend)
    }

    #[test]
    fn stored_logos_use_one_write_and_poll_status() {
        let (mut app, mut backend) = app_with_one("logos");
        backend.answer(&[HEALTHY]);
        backend.answer(&[HEALTHY]);
        let logo = NvLogo::from_raster(1, &[0x80]).unwrap();
        let logos = [logo];
        app.define_stored_logos(&mut backend, &logos).unwrap();
        assert_eq!(&backend.written()[5..20], nv_logo_define(&logos).unwrap());
        assert_eq!(
            backend.written(),
            [
                0x10, 4, 1, 0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0, 0,
                0x10, 4, 1
            ]
        );
        assert_eq!(backend.device.borrow().writes, 1);
        assert!(backend.device.borrow().timeouts[3] >= Duration::from_secs(30));
        assert_eq!(
            app.log.last().unwrap().message,
            "Sent the upload command for 1 logo (17 bytes)."
        );
    }

    #[test]
    fn clear_stored_logos_sends_one_blank_image() {
        let (mut app, mut backend) = app_with_one("clear");
        backend.answer(&[HEALTHY]);
        backend.answer(&[HEALTHY]);
        app.clear_stored_logos(&mut backend).unwrap();
        assert_eq!(&backend.written()[5..20], nv_logo_clear());
        assert_eq!(
            backend.written(),
            [
                0x10, 4, 1, 0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0x10, 4, 1
            ]
        );
        assert_eq!(backend.opened, 1);
        assert_eq!(backend.device.borrow().writes, 1);
        assert!(app.log.last().unwrap().message.contains("clear"));
    }

    fn clear_without_pauses(
        app: &mut App,
        backend: &mut MockBackend,
    ) -> Result<(), StoredLogoError> {
        app.send_stored_logos(
            backend,
            &nv_logo_clear(),
            0,
            LOGO_STATUS_WAIT,
            Duration::ZERO,
        )
    }

    #[test]
    fn stored_logos_retry_missing_and_invalid_answers() {
        for first in [None, Some(vec![]), Some(vec![0xff])] {
            let (mut app, mut backend) = app_with_one("retry");
            backend.device.borrow_mut().answers.push_back(first);
            backend.answer(&[HEALTHY]);
            backend.answer(&[HEALTHY]);
            clear_without_pauses(&mut app, &mut backend).unwrap();
            assert_eq!(
                backend.written(),
                [
                    0x10, 4, 1, 0x10, 4, 1,
                    0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                    0x10, 4, 1
                ]
            );
            assert_eq!(backend.device.borrow().drains, 3);
            assert_eq!(backend.device.borrow().writes, 1);
        }
    }

    #[test]
    fn stored_logos_stop_at_the_first_offline_answer() {
        let (mut app, mut backend) = app_with_one("offline");
        backend.answer(&[0x1a]);
        backend.answer(&[HEALTHY]);
        let initial_log = app.log.clone();
        assert_eq!(
            clear_without_pauses(&mut app, &mut backend).unwrap_err(),
            StoredLogoError::NotSent(
                "The printer is not ready, so nothing was sent. The printer is offline.".into()
            )
        );
        assert_eq!(backend.written(), [0x10, 4, 1]);
        assert_eq!(backend.device.borrow().drains, 1);
        assert_eq!(backend.device.borrow().writes, 0);
        assert_eq!(app.log, initial_log);
    }

    #[test]
    fn stored_logos_report_the_last_of_three_failures() {
        for (answer, cause) in [
            (Some(vec![0xff]), "invalid status answer FF"),
            (
                Some(vec![HEALTHY, HEALTHY]),
                "invalid status answer: 2 bytes (12 12)",
            ),
            (Some(vec![]), "no answer"),
            (None, "timed out reading from printer"),
        ] {
            let (mut app, mut backend) = app_with_one("readiness");
            backend.answer(&[0xfe]);
            backend.answer(&[]);
            if let Some(bytes) = answer {
                backend.answer(&bytes);
            }
            let initial_log = app.log.clone();
            assert_eq!(
                clear_without_pauses(&mut app, &mut backend).unwrap_err(),
                StoredLogoError::NotSent(format!(
                    "The printer is not ready, so nothing was sent. {cause}"
                ))
            );
            assert_eq!(backend.written(), [0x10, 4, 1, 0x10, 4, 1, 0x10, 4, 1]);
            assert_eq!(backend.device.borrow().drains, 3);
            assert_eq!(backend.device.borrow().writes, 0);
            assert_eq!(app.log, initial_log);
        }
    }

    #[test]
    fn stored_logo_errors_before_writing_leave_the_log_unchanged() {
        let mut app = App::new(temp_dir("missing-printer"));
        let mut backend = MockBackend::new(vec![]);
        let initial_log = app.log.clone();
        assert_eq!(
            app.clear_stored_logos(&mut backend).unwrap_err(),
            StoredLogoError::NotSent("no printer connected".into())
        );
        assert_eq!(app.log, initial_log);

        let (mut app, mut backend) = app_with_one("busy");
        let initial_log = app.log.clone();
        assert!(matches!(
            app.define_stored_logos(&mut backend, &[]),
            Err(StoredLogoError::NotSent(_))
        ));
        assert_eq!(backend.opened, 0);
        backend.device.borrow_mut().busy = true;
        assert_eq!(
            app.clear_stored_logos(&mut backend).unwrap_err(),
            StoredLogoError::NotSent("The print queue is busy.".into())
        );
        assert_eq!(backend.device.borrow().writes, 0);
        assert!(backend.written().is_empty());
        assert_eq!(app.log, initial_log);
    }

    #[test]
    fn stored_logo_clear_reports_and_logs_a_failed_write() {
        let (mut app, mut backend) = app_with_one("failed-clear");
        let start = app.log.len();
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().fail_write = true;
        assert_eq!(
            app.clear_stored_logos(&mut backend).unwrap_err(),
            StoredLogoError::MayHaveSent("The clear command was interrupted, so the stored logos may be incomplete and the printer may still be waiting for image data. Switch the printer off and on before anything is printed, then clear the logos again. The device disconnected.".into())
        );
        assert_eq!(
            &app.log[start..],
            &[LogEntry::error(
                "The write failed while sending the clear command with 1 blank logo (17 bytes)."
            )]
        );
        assert_eq!(backend.device.borrow().writes, 1);
        assert_eq!(backend.written(), [0x10, 4, 1]);
    }

    #[test]
    fn stored_logo_upload_reports_and_logs_a_failed_write() {
        let (mut app, mut backend) = app_with_one("failed-upload");
        let start = app.log.len();
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().fail_write = true;
        let logos = [
            NvLogo::from_raster(1, &[0x80]).unwrap(),
            NvLogo::from_raster(1, &[0x40]).unwrap(),
        ];
        assert_eq!(
            app.define_stored_logos(&mut backend, &logos).unwrap_err(),
            StoredLogoError::MayHaveSent("The upload was interrupted, so the stored logos may be incomplete and the printer may still be waiting for image data. Switch the printer off and on before anything is printed, then upload the logos again. The device disconnected.".into())
        );
        assert_eq!(
            &app.log[start..],
            &[LogEntry::error(
                "The write failed while sending the upload command for 2 logos (29 bytes)."
            )]
        );
        assert_eq!(backend.device.borrow().writes, 1);
        assert_eq!(backend.written(), [0x10, 4, 1]);
    }

    #[test]
    fn stored_logo_timeout_reports_completed_write() {
        let (mut app, mut backend) = app_with_one("silent");
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().busy_after_write = true;
        let err = app
            .send_stored_logos(
                &mut backend,
                &nv_logo_clear(),
                0,
                Duration::from_millis(10),
                Duration::ZERO,
            )
            .unwrap_err();
        assert_eq!(err, StoredLogoError::Unconfirmed("The command was sent and the printer has not answered since. Check its power, then print a logo. The print queue is busy.".into()));
        assert_eq!(backend.device.borrow().writes, 1);
        assert_eq!(
            backend.written(),
            [
                0x10, 4, 1, 0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0x10, 4, 1
            ]
        );
    }

    #[test]
    fn stored_logo_restart_retries_only_status() {
        let (mut app, mut backend) = app_with_one("restart");
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().disconnect_after_write = true;
        backend.answer(&[0xff]);
        backend.answer(&[HEALTHY]);
        app.send_stored_logos(
            &mut backend,
            &nv_logo_clear(),
            0,
            Duration::from_secs(1),
            Duration::ZERO,
        )
        .unwrap();
        assert_eq!(backend.opened, 2);
        assert_eq!(backend.device.borrow().writes, 1);
        assert_eq!(backend.device.borrow().drains, 4);
    }

    #[test]
    fn stored_logo_restart_rejects_replacement_at_same_port() {
        let (mut app, mut backend) = app_with_one("replacement");
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().disconnect_after_write = true;
        backend.printers = vec![printer_at(Some("B2"), "A1")];
        backend.answer(&[HEALTHY]);
        assert!(app
            .send_stored_logos(
                &mut backend,
                &nv_logo_clear(),
                0,
                Duration::from_millis(10),
                Duration::ZERO
            )
            .is_err());
        assert_eq!(backend.opened, 1);
        assert_eq!(backend.device.borrow().drains, 2);
        assert_eq!(backend.device.borrow().answers.len(), 1);
    }

    #[test]
    fn single_printer_is_selected_automatically() {
        let (app, _) = app_with_one("single");
        assert_eq!(app.selected, Some(0));
    }

    #[test]
    fn several_printers_require_an_explicit_selection() {
        let (mut app, mut backend) = app_with_two("several");
        assert_eq!(app.selected, None);
        let err = app.require_printer().unwrap_err();
        assert!(err.contains("2 printers connected"), "{err}");
        assert!(err.contains("RongtaUSB PORT:SN-A1"), "{err}");
        assert!(err.contains("RongtaUSB PORT:SN-B2"), "{err}");
        // Device operations and saving refuse instead of picking one.
        assert!(app.print_test(&mut backend).is_err());
        assert!(app.save_settings().is_err());
        assert_eq!(backend.opened, 0);
    }

    #[test]
    fn refresh_keeps_selection_by_port() {
        let (mut app, mut backend) = app_with_two("keep");
        app.select(1);
        let second = app.printers[1].port_name.clone();
        backend.printers.reverse();
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected_printer().unwrap().port_name, second);
    }

    #[test]
    fn refresh_does_not_move_a_vanished_selection() {
        let (mut app, mut backend) = app_with_two("vanish");
        app.select(1);
        backend.printers.remove(1);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, None);
        // Even though exactly one printer is left.
        assert_eq!(app.printers.len(), 1);
    }

    #[test]
    fn refresh_keeps_unsaved_edits() {
        let (mut app, mut backend) = app_with_one("dirty");
        app.set_setting("density", SettingValue::Number(7)).unwrap();
        app.refresh(&mut backend).unwrap();
        assert!(app.has_unsaved_changes());
        assert_eq!(app.settings.get_u32("density"), 7);
        // Re-selecting the selected printer keeps them as well.
        app.select(0);
        assert_eq!(app.settings.get_u32("density"), 7);
        assert!(app.has_unsaved_changes());
    }

    #[test]
    fn try_select_refuses_to_discard_edits() {
        let (mut app, _) = app_with_two("trysel");
        app.try_select(0).unwrap();
        app.set_setting("density", SettingValue::Number(7)).unwrap();
        assert!(app.try_select(1).is_err());
        assert_eq!(app.selected, Some(0));
        assert!(app.try_select(0).is_ok());
        assert!(app.try_select(9).is_err());
    }

    #[test]
    fn test_page_contains_esc_pos() {
        let page = TestPage::default().encode();
        assert_eq!(&page[..2], &[rongta_escpos::ESC, b'@']);
        assert!(page.ends_with(&[0x1D, 0x56, 1]));
    }

    #[test]
    fn settings_are_saved_per_port() {
        let (mut app, _) = app_with_one("save");
        app.set_setting("density", SettingValue::Number(3)).unwrap();
        app.save_settings().unwrap();
        assert!(!app.has_unsaved_changes());
        app.settings.reset();
        app.selected = None;
        app.select(0);
        assert_eq!(app.settings.get_u32("density"), 3);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn default_profile_applies_to_new_printers() {
        let mut app = App::new(temp_dir("default"));
        app.set_setting("density", SettingValue::Number(5)).unwrap();
        app.save_default_settings().unwrap();
        app.dirty = false;
        let mut backend = MockBackend::new(vec![printer("A1")]);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.settings.get_u32("density"), 5);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn select_without_printer_is_a_noop() {
        let mut app = App::new("/tmp/none");
        app.select(3);
        assert!(app.selected.is_none());
        assert_eq!(app.require_printer().unwrap_err(), "no printer connected");
    }

    #[test]
    fn settings_file_names_are_distinct() {
        let ports = [
            "RongtaUSB PORT:ID-5&2a5d1e1&0&2",
            "RongtaUSB PORT:ID-5_2a5d1e1_0_2",
            "RongtaUSB PORT:SN-abc",
            "RongtaUSB PORT:SN-ABC",
            "RongtaUSB PORT:SN-ABC~0123456789abcdef",
            "RongtaUSB PORT:SN-ABC_0123456789abcdef",
            "RongtaUSB_PORT_SN-ABC",
            "RongtaUSB PORT:SN-ABC",
        ];
        let mut names: Vec<String> = ports
            .iter()
            .map(|p| settings_file_name(p).to_ascii_lowercase())
            .collect();
        names.sort();
        names.dedup();
        // The last entry repeats the fourth one.
        assert_eq!(names.len(), ports.len() - 1);
        for name in &names {
            assert!(name.ends_with(".ini"));
            assert!(name.len() < 200, "{name}");
            assert!(!name.contains(['\\', '/', ':', ' ']), "{name}");
            assert_ne!(name, "default.ini");
        }
    }

    #[test]
    fn settings_file_name_keeps_historical_names() {
        assert_eq!(
            settings_file_name("RongtaUSB PORT:SN-12345678"),
            "RongtaUSB_PORT_SN-12345678.ini"
        );
        let long = format!("RongtaUSB PORT:SN-{}", "x".repeat(400));
        assert!(settings_file_name(&long).len() < 200);
    }

    #[test]
    fn legacy_settings_file_is_read_when_unambiguous() {
        let dir = temp_dir("legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = PrinterSettings::default();
        settings.set("density", SettingValue::Number(9)).unwrap();
        // Written by an earlier version for the instance port of 5&2a5d1e1&0&2.
        std::fs::write(
            dir.join("RongtaUSB_PORT_ID-5_2a5d1e1_0_2.ini"),
            settings.to_ini(),
        )
        .unwrap();
        let loaded = load_port_settings(&dir, "RongtaUSB PORT:ID-5&2a5d1e1&0&2").unwrap();
        assert_eq!(loaded.get_u32("density"), 9);
        // The same device now has a serial port name: found through its
        // instance.
        let p = printer_at(Some("NEW1"), "5&2a5d1e1&0&2");
        let profile = load_port_profile(&dir, &p.port_name, Some(&p)).unwrap();
        assert_eq!(profile.settings.get_u32("density"), 9);
        assert!(load_port_profile(&dir, &p.port_name, None).is_none());
        // A name that several ports collapsed into is ignored.
        assert!(load_port_settings(&dir, "RongtaUSB PORT:ID-5_2a5d1e1_0_2").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_live_in_the_wrongta_folder() {
        // %APPDATA%\Wrongta on Windows, wrongta elsewhere. The old Rongta
        // folder is never read: the app update moves the profiles once.
        let dir = default_settings_dir();
        let name = dir.file_name().unwrap().to_string_lossy().to_string();
        assert!(name.eq_ignore_ascii_case("wrongta"), "{}", dir.display());
    }

    #[test]
    fn a_moved_profile_loads_for_the_same_printer() {
        // The RP332 on USB001 has no firmware serial number, so its USB
        // instance ID determines the profile filename. Renaming the queue
        // leaves that identity unchanged, so the printer keeps its profile.
        const PROFILE_FILE: &str = "RongtaUSB_PORT_ID-gd100000000000001~d8a65bf563f6141a.ini";
        let usb001 = printer_at(None, "gd100000000000001");
        assert_eq!(usb001.port_name, "RongtaUSB PORT:ID-gd100000000000001");
        assert_eq!(settings_file_name(&usb001.port_name), PROFILE_FILE);

        let dir = temp_dir("profile-moved").join("Wrongta");
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = PrinterSettings::default();
        settings.set("density", SettingValue::Number(9)).unwrap();
        std::fs::write(dir.join(PROFILE_FILE), settings.to_ini()).unwrap();

        let profile = load_port_profile(&dir, &usb001.port_name, Some(&usb001)).unwrap();
        assert_eq!(profile.settings.get_u32("density"), 9);
        assert_eq!(profile.path, dir.join(PROFILE_FILE));
        let app = App::new(dir.clone());
        assert_eq!(app.settings_path(&usb001.port_name), dir.join(PROFILE_FILE));
        assert_eq!(
            app.load_settings_for(&usb001.port_name).map(|s| s.get_u32("density")),
            Some(9)
        );

        // The second RP332 (USB003) never gets USB001's profile.
        let usb003 = printer_at(None, "gd1000000000a0002");
        assert_ne!(settings_file_name(&usb003.port_name), PROFILE_FILE);
        assert!(load_port_profile(&dir, &usb003.port_name, Some(&usb003)).is_none());
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn legacy_fallback_never_reads_another_ports_file() {
        let dir = temp_dir("legacy-case");
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = PrinterSettings::default();
        settings.set("density", SettingValue::Number(9)).unwrap();
        // The current file of port SN-ABC. On NTFS "SN-abc" would open the
        // same file through the legacy name, so there must be no fallback.
        std::fs::write(
            dir.join(settings_file_name("RongtaUSB PORT:SN-ABC")),
            settings.to_ini(),
        )
        .unwrap();
        for port in [
            "RongtaUSB PORT:SN-abc",
            "RongtaUSB PORT:SN-ABC~0123456789abcdef",
        ] {
            assert_eq!(legacy_settings_file_name(port), None, "{port}");
        }
        // Legacy names of ports with `&` always contain `_`, which no
        // current name does.
        for port in [
            "RongtaUSB PORT:ID-5&2a5d1e1&0&2",
            "RongtaUSB PORT:ID-5&ABC&0&1",
        ] {
            let legacy = legacy_settings_file_name(port).unwrap();
            assert!(legacy.contains("ID-5_"), "{legacy}");
            for other in ["RongtaUSB PORT:SN-ABC", "RongtaUSB PORT:ID-5&ABC&0&1"] {
                assert!(!settings_file_name(other).eq_ignore_ascii_case(&legacy));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_profiles_load_value_by_value() {
        let dir = temp_dir("lenient");
        std::fs::create_dir_all(&dir).unwrap();
        let port = "RongtaUSB PORT:SN-OLD1";
        // An earlier version wrote a raw tab into a text value.
        std::fs::write(
            dir.join(settings_file_name(port)),
            "[base]\ndensity=5\n[communication]\nnetwork_ip=10.0.0.1\tx\n",
        )
        .unwrap();
        let profile = load_port_profile(&dir, port, None).unwrap();
        assert_eq!(profile.settings.get_u32("density"), 5);
        assert_eq!(profile.warnings.len(), 1, "{:?}", profile.warnings);

        let mut app = App::new(&dir);
        let mut backend = MockBackend::new(vec![printer("OLD1")]);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.settings.get_u32("density"), 5);
        assert_eq!(app.load_warnings.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_values_win_only_when_changed_since_the_last_save() {
        let values = |pairs: &[(&str, &str)]| -> RegistryValues {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        let current = values(&[("density", "5"), ("speed", "2")]);
        // Never saved: the registry wins.
        assert_eq!(registry_overrides(&current, None), current);
        // Saved while the registry held these values: the user's own
        // profile wins (a non-administrator's edit is not reverted).
        assert!(registry_overrides(&current, Some(&current)).is_empty());
        // Changed on the property page since: that value wins.
        let snapshot = values(&[("density", "5"), ("speed", "1")]);
        assert_eq!(
            registry_overrides(&current, Some(&snapshot)),
            values(&[("speed", "2")])
        );

        let (mut app, _) = app_with_one("snapshot");
        let port = app.selected_printer().unwrap().port_name.clone();
        app.set_setting("density", SettingValue::Number(3)).unwrap();
        // No profile of its own yet: everything from the registry.
        assert_eq!(app.registry_overrides(&port, &current), current);
        app.save_settings().unwrap();
        app.record_registry_snapshot(&port, &current).unwrap();
        assert_eq!(
            load_registry_snapshot(&app.settings_dir, &port),
            Some(current.clone())
        );
        assert!(app.registry_overrides(&port, &current).is_empty());
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn only_query_status_uses_the_relaxed_rule_for_waiting_jobs() {
        struct RecordingBackend {
            mock: MockBackend,
            calls: Vec<&'static str>,
        }

        impl Backend for RecordingBackend {
            fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
                self.mock.printers()
            }

            fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
                self.calls.push("open");
                self.mock.open(printer)
            }

            fn open_with_timeout(
                &mut self,
                printer: &UsbPrinter,
                timeout: Duration,
            ) -> Result<Box<dyn Connection>, String> {
                self.calls.push("open_with_timeout");
                self.mock.open_with_timeout(printer, timeout)
            }

            fn open_for_status(
                &mut self,
                printer: &UsbPrinter,
                timeout: Duration,
            ) -> Result<Box<dyn Connection>, String> {
                self.calls.push("open_for_status");
                self.mock.open_for_status(printer, timeout)
            }
        }

        let (mut app, mock) = app_with_one("status_open");
        for _ in 0..4 {
            mock.answer(&[HEALTHY]);
        }
        let mut backend = RecordingBackend {
            mock,
            calls: Vec::new(),
        };
        app.query_status(&mut backend).unwrap();
        assert_eq!(std::mem::take(&mut backend.calls), ["open_for_status"]);

        app.write(&mut backend, b"test").unwrap();
        assert_eq!(std::mem::take(&mut backend.calls), ["open_with_timeout"]);

        app.apply_settings(&mut backend).unwrap();
        assert_eq!(std::mem::take(&mut backend.calls), ["open_with_timeout"]);

        app.apply_group(&mut backend, rongta_settings::ConfigGroup::PaperSave)
            .unwrap();
        assert_eq!(std::mem::take(&mut backend.calls), ["open_with_timeout"]);

        assert!(app.print_stored_logo(&mut backend, 257).is_err());
        assert!(backend.calls.is_empty());
        app.print_stored_logo(&mut backend, 3).unwrap();
        assert_eq!(std::mem::take(&mut backend.calls), ["open_with_timeout"]);

        backend.mock.answer(&[1]);
        app.query_cutter_counter(&mut backend).unwrap();
        assert_eq!(backend.calls, ["open_with_timeout"]);
    }

    #[test]
    fn query_status_decodes_four_answers() {
        let (mut app, backend) = app_with_one("status");
        let mut backend = backend;
        for b in [HEALTHY, HEALTHY | 0x04, HEALTHY, HEALTHY | 0x60] {
            backend.answer(&[b]);
        }
        app.timeout = Duration::from_millis(1234);
        let report = app.query_status(&mut backend).unwrap();
        assert!(report.printer.online);
        assert!(report.offline.cover_open);
        assert!(report.paper.paper_end);
        assert_eq!(
            app.status_raw,
            Some([Some(0x12), Some(0x16), Some(0x12), Some(0x72)])
        );
        let dev = backend.device.borrow();
        // Input is drained before every request.
        assert_eq!(dev.drains, 4);
        // App.timeout is used for writes and reads.
        assert!(dev
            .timeouts
            .iter()
            .all(|t| *t == Duration::from_millis(1234)));
        assert_eq!(dev.written, [16, 4, 1, 16, 4, 2, 16, 4, 3, 16, 4, 4]);
    }

    #[test]
    fn query_status_retries_invalid_answers() {
        let (mut app, mut backend) = app_with_one("retry");
        // A stray byte, then a multi-byte packet, then valid answers.
        backend.answer(&[0x18]);
        backend.answer(&[HEALTHY]);
        backend.answer(&[0x10, 0x0F, 0x00, 0x00]);
        backend.answer(&[HEALTHY]);
        backend.answer(&[HEALTHY]);
        backend.answer(&[HEALTHY]);
        let report = app.query_status(&mut backend).unwrap();
        assert!(report.printer.online);
        assert_eq!(app.status_raw, Some([Some(HEALTHY); 4]));
    }

    #[test]
    fn query_status_rejects_garbage() {
        let (mut app, mut backend) = app_with_one("garbage");
        backend.answer(&[0xFF]);
        backend.answer(&[0xFF]);
        for _ in 0..3 {
            backend.answer(&[HEALTHY]);
        }
        let err = app.query_status(&mut backend).unwrap_err();
        assert!(err.contains("status request 1"), "{err}");
        assert!(err.contains("invalid status answer FF"), "{err}");
        assert_eq!(app.status, None);
        assert_eq!(app.status_raw.unwrap()[0], None);
        assert_eq!(app.status_raw.unwrap()[1], Some(HEALTHY));
    }

    #[test]
    fn status_answer_validation() {
        assert_eq!(validate_status_answer(&[0x12]), Ok(0x12));
        assert!(validate_status_answer(&[]).is_err());
        assert!(validate_status_answer(&[0x00]).is_err());
        assert!(validate_status_answer(&[0x93]).is_err());
        assert!(validate_status_answer(&[0x12, 0x12]).is_err());
    }

    #[test]
    fn hex_validation() {
        assert_eq!(parse_hex("1b 40,0a").unwrap(), vec![0x1B, 0x40, 0x0A]);
        assert_eq!(parse_hex("1B400A").unwrap(), vec![0x1B, 0x40, 0x0A]);
        assert_eq!(parse_hex("").unwrap(), Vec::<u8>::new());
        assert!(parse_hex("1b4").is_err());
        assert!(parse_hex("zz").is_err());
    }

    #[test]
    fn hex_rejects_signs_and_non_ascii() {
        assert!(parse_hex("+1+2").is_err());
        assert!(parse_hex("-1").is_err());
        assert!(parse_hex("0x1b").is_err());
        // These used to panic on a char boundary.
        assert!(parse_hex("a\u{e9}b").is_err());
        assert!(parse_hex("a\u{20ac}").is_err());
        // Full-width digits are not ASCII hex.
        assert!(parse_hex("\u{ff11}\u{ff12}").is_err());
        let err = parse_hex("12 3g").unwrap_err();
        assert!(err.contains("'g'") && err.contains("position 5"), "{err}");
    }

    #[test]
    fn apply_group_sends_exactly_the_group_frames() {
        let (mut app, mut backend) = app_with_one("group");
        app.set_setting("paper_save_top", SettingValue::Bool(true))
            .unwrap();
        app.apply_group(&mut backend, rongta_settings::ConfigGroup::PaperSave)
            .unwrap();
        let frames = app
            .settings
            .group_frames(rongta_settings::ConfigGroup::PaperSave)
            .unwrap();
        assert_eq!(backend.written(), frames.concat());
        assert_eq!(backend.written()[7], 0x01);
        // A group that cannot be built sends nothing at all.
        let (mut app2, mut backend2) = app_with_one("group2");
        app2.set_setting("network_dhcp", SettingValue::Bool(false))
            .unwrap();
        app2.set_setting("network_ip", SettingValue::Text("127.0.0.1".into()))
            .unwrap();
        assert!(app2
            .apply_group(&mut backend2, rongta_settings::ConfigGroup::Ethernet)
            .is_err());
        assert!(backend2.written().is_empty());
    }

    #[test]
    fn print_stored_logo_sends_fs_p() {
        let (mut app, mut backend) = app_with_one("logo");
        assert!(app.print_stored_logo(&mut backend, 0).is_err());
        assert!(backend.written().is_empty());
        app.print_stored_logo(&mut backend, 3).unwrap();
        let w = backend.written();
        assert_eq!(&w[..6], &[0x1B, 0x40, 0x1C, 0x70, 0x03, 0x00]);
        assert!(app.set_setting("logo_slot", SettingValue::Number(65)).is_err());
    }

    #[test]
    fn writes_never_start_with_1f_77() {
        let (mut app, mut backend) = app_with_one("guard");
        assert!(app.send_hex(&mut backend, "1F 77 00").is_err());
        assert!(app.write(&mut backend, &[0x1F, 0x77, 0x01]).is_err());
        assert!(backend.written().is_empty());
    }

    #[test]
    fn apply_settings_sends_no_physical_actions() {
        let (mut app, mut backend) = app_with_one("apply");
        app.set_setting("paper_width", SettingValue::Number(58))
            .unwrap();
        app.set_setting("drawer_kick", SettingValue::Bool(true))
            .unwrap();
        app.apply_settings(&mut backend).unwrap();
        assert!(app.log.iter().any(|e| e.kind == LogKind::Sent));
        let written = backend.written();
        assert_eq!(written, app.settings.to_escpos());
        let actions = app.settings.action_escpos();
        assert!(!actions.is_empty());
        assert!(!written
            .windows(actions.len())
            .any(|w| w == actions.as_slice()));
        // No drawer kick (ESC p) or cut (GS V) anywhere in the stream.
        assert!(!written.windows(2).any(|w| w == [0x1B, b'p']));
        assert!(!written.windows(2).any(|w| w == [0x1D, b'V']));
    }

    #[test]
    fn writes_use_the_app_timeout() {
        let (mut app, mut backend) = app_with_one("wtimeout");
        app.timeout = Duration::from_secs(20);
        app.initialize(&mut backend).unwrap();
        assert_eq!(backend.device.borrow().timeouts, [Duration::from_secs(20)]);
    }

    #[test]
    fn identity_is_checked_at_open_time() {
        let a = printer_at(Some("SN-A"), "5&1&0&2");
        // Same USB port (same interface path), different printer.
        let b = printer_at(Some("SN-B"), "5&1&0&2");
        assert!(check_identity(&a, std::slice::from_ref(&a)).is_ok());
        let err = check_identity(&a, std::slice::from_ref(&b)).unwrap_err();
        assert!(err.contains("refresh"), "{err}");
        // Gone entirely.
        assert!(check_identity(&a, &[]).is_err());
        // Path comparison ignores case.
        let mut upper = a.clone();
        upper.path = upper.path.to_ascii_uppercase();
        assert!(check_identity(&a, &[upper]).is_ok());
        // No serial at all: the instance identity must still match.
        let plain = printer_at(None, "5&1&0&3");
        assert_eq!(plain.id, DeviceId::instance("5&1&0&3"));
        assert!(check_identity(&plain, std::slice::from_ref(&plain)).is_ok());
    }
}
