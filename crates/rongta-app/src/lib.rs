//! Application state shared by the CLI and the GUI.
//!
//! The original `PrinterTool.exe` mixed dialog code with device access. Here
//! all state changes and printer operations live in [`App`], behind the
//! [`Backend`] trait. The GUI is a thin view over the same object the CLI
//! uses, and tests drive it with [`MockBackend`].

use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rongta_escpos::codepage::{self, TextEncoder};
use rongta_escpos::guard;
use rongta_escpos::{
    is_status_byte, nv_logo_define, rp332::nv_logo_clear, CutMode, ErrorStatus, EscPos, NvLogo,
    OfflineStatus, PaperStatus, PrinterStatus, StatusReport,
};
use rongta_settings::ini::NO_SETTINGS;
use rongta_settings::{def, PrinterSettings, Section, SettingValue};
use rongta_usb::{DeviceId, DeviceLock, Transport, UsbPrinter, DEFAULT_TIMEOUT, PORT_PREFIX};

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
pub mod raw_queue;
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

    /// Read what follows an answer returned by [`Connection::query`]. Empty
    /// when nothing arrives within `timeout`. The default never has more.
    fn read_more(&mut self, _timeout: Duration) -> Result<Vec<u8>, String> {
        Ok(Vec::new())
    }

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

    /// Check again that no print job uses the printer. Windows jobs do not
    /// take the device lock, so one can start after the connection was
    /// opened. The default does nothing.
    fn check_idle(&mut self) -> Result<(), String> {
        Ok(())
    }

    /// What the user should know about the state in which an earlier program
    /// may have left the printer. [`App`] logs it once per connection. The
    /// default is nothing.
    fn notice(&self) -> Option<String> {
        None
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
/// The queue is checked before the device is opened, for a quick answer, and
/// again as the last step, because verifying the identity in between can take
/// seconds. A job that starts after the last check can still interleave with
/// commands. The backend verifies the selected device's identity while the
/// handle is open (see `open_in_order` for what that proves).
pub struct UsbBackend;

/// Number of reads [`UsbConnection::drain_input`] issues at most.
const MAX_DRAIN_READS: usize = 32;
/// How long [`UsbConnection::drain_input`] waits for stale input per read.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(20);
/// Read buffer for one answer. Larger than any answer we expect so that a
/// bulk-IN packet never overflows the request. The network and the simulated
/// connections use the same size, and [`Connection::read_more`] gives the
/// rest of a longer answer.
pub(crate) const ANSWER_BUFFER_LEN: usize = 64;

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
    lock: DeviceLock,
    /// The record of the device as it was when the handle was opened.
    printer: UsbPrinter,
    status_only: bool,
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

    fn read_more(&mut self, timeout: Duration) -> Result<Vec<u8>, String> {
        let mut buf = [0u8; ANSWER_BUFFER_LEN];
        match self.conn.read(&mut buf, timeout) {
            Ok(n) => Ok(buf[..n.min(buf.len())].to_vec()),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(Vec::new()),
            Err(e) => Err(e.to_string()),
        }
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

    fn check_idle(&mut self) -> Result<(), String> {
        spooler::check_idle(&self.printer, self.status_only)
    }

    fn notice(&self) -> Option<String> {
        self.lock
            .was_abandoned()
            .then(|| abandoned_notice(&self.printer.port_name))
    }
}

/// For a lock whose holder died. Only a program that was already waiting for
/// the lock learns of that ([`DeviceLock::was_abandoned`]), so no text may
/// suggest that every crash is noticed.
fn abandoned_notice(port: &str) -> String {
    format!(
        "Another Wrongta program stopped while it was using {port}. If the next printout is \
         wrong, switch the printer off and on."
    )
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
                    "{port} is busy because another Wrongta program is using it, possibly in \
                     another signed-in user's session. Try again when it has finished."
                )
            } else {
                format!("cannot lock {port}: {e}")
            }
        })?;
        let (mut conn, printer) = open_in_order(
            printer,
            |printer| spooler::check_idle(printer, status_only),
            || {
                rongta_usb::Connection::open_printer(printer)
                    .map_err(|e| format!("cannot open {port}: {e}"))
            },
            || {
                rongta_usb::enumerate_for_check()
                    .map_err(|e| format!("cannot verify the identity of {port}: {e}"))
            },
        )?;
        conn.set_timeout(timeout);
        Ok(Box::new(UsbConnection {
            conn,
            lock,
            printer,
            status_only,
        }))
    }
}

/// The steps of [`UsbBackend::open_checked`] once the device lock is held.
/// Returns the connection and the current record of the device.
fn open_in_order<C>(
    printer: &UsbPrinter,
    check_idle: impl Fn(&UsbPrinter) -> Result<(), String>,
    open: impl FnOnce() -> Result<C, String>,
    enumerate: impl FnOnce() -> Result<Vec<UsbPrinter>, String>,
) -> Result<(C, UsbPrinter), String> {
    check_idle(printer)?;
    let conn = open()?;
    // Check after opening: the handle now pins the device, so the device
    // listed at this path is the one the handle refers to. A known device is
    // not asked for its ID again. The list holds the ID it gave since Windows
    // last reported its arrival, so a printer that took its place without a
    // new arrival would go unnoticed.
    let mut now = same_device(printer, &enumerate()?)?.clone();
    // Windows can have given the printer another USB port, and with it
    // another queue, since the last refresh. Reading the number can also
    // fail for a moment, and then the cached one is the best there is.
    if now.usb_port.is_none() {
        now.usb_port.clone_from(&printer.usb_port);
    }
    check_idle(&now)?;
    Ok((conn, now))
}

/// Check that the device enumerated at `expected.path` still has the
/// identity of `expected` (the record cached by the last refresh).
///
/// Interface paths of devices without a USB serial number depend on the
/// USB port, so a different printer plugged into the same port gets the
/// same path. Writing to it would send settings meant for one printer to
/// another.
pub fn check_identity(expected: &UsbPrinter, current: &[UsbPrinter]) -> Result<(), String> {
    same_device(expected, current).map(drop)
}

/// The record in `current` of the device that [`check_identity`] accepts.
fn same_device<'a>(
    expected: &UsbPrinter,
    current: &'a [UsbPrinter],
) -> Result<&'a UsbPrinter, String> {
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
    Ok(found)
}

/// One line in the activity log.
///
/// Two entries are equal when kind and message are; the time is not compared.
#[derive(Debug, Clone)]
pub struct LogEntry {
    pub kind: LogKind,
    pub message: String,
    /// When the entry was made.
    pub time: SystemTime,
}

impl PartialEq for LogEntry {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.message == other.message
    }
}

impl Eq for LogEntry {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogKind {
    Info,
    Success,
    Error,
    Sent,
    Received,
}

impl LogEntry {
    fn new(kind: LogKind, message: String) -> Self {
        LogEntry {
            kind,
            message,
            time: SystemTime::now(),
        }
    }
    pub fn info(message: impl Into<String>) -> Self {
        Self::new(LogKind::Info, message.into())
    }
    pub fn success(message: impl Into<String>) -> Self {
        Self::new(LogKind::Success, message.into())
    }
    pub fn error(message: impl Into<String>) -> Self {
        Self::new(LogKind::Error, message.into())
    }
    pub fn sent(message: impl Into<String>) -> Self {
        Self::new(LogKind::Sent, message.into())
    }
    pub fn received(message: impl Into<String>) -> Self {
        Self::new(LogKind::Received, message.into())
    }

    /// The time of day as text, see [`time_text`].
    pub fn time_text(&self) -> String {
        time_text(self.time)
    }
}

/// The time of day of `time` as `14:03:27`, in the user's time zone on
/// Windows and as UTC (`14:03:27 UTC`) elsewhere.
pub fn time_text(time: SystemTime) -> String {
    #[cfg(windows)]
    if let Some(text) = local_time_text(time) {
        return text;
    }
    utc_time_text(time)
}

/// `time` in 100 ns units since 1601-01-01 UTC, the FILETIME of Windows.
#[cfg(any(windows, test))]
fn filetime_ticks(time: SystemTime) -> Option<u64> {
    const UNIX_EPOCH_SECS: u64 = 11_644_473_600;
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let secs = since.as_secs().checked_add(UNIX_EPOCH_SECS)?;
    secs.checked_mul(10_000_000)?
        .checked_add(u64::from(since.subsec_nanos() / 100))
}

#[cfg(windows)]
fn local_time_text(time: SystemTime) -> Option<String> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    let ticks = filetime_ticks(time)?;
    let filetime = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    // SAFETY: All pointers are to live structures of the declared types. A
    // null time zone means the one Windows currently uses.
    let ok = unsafe {
        FileTimeToSystemTime(&filetime, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) != 0
    };
    ok.then(|| format!("{:02}:{:02}:{:02}", local.wHour, local.wMinute, local.wSecond))
}

fn utc_time_text(time: SystemTime) -> String {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (hours, minutes) = (secs / 3600 % 24, secs / 60 % 60);
    format!("{hours:02}:{minutes:02}:{:02} UTC", secs % 60)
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
    /// Refuse text with characters that are in none of the printer's code
    /// pages, such as Chinese ones or control codes.
    pub fn check(&self) -> Result<(), String> {
        [&self.title, &self.subtitle, &self.body]
            .into_iter()
            .try_for_each(|text| codepage::encode_text(text).map(drop))
            .map_err(|e| format!("The test page was not printed because {e}. Change the text."))
    }

    /// The bytes of the page. ASCII text gives the same bytes as in version
    /// 0.4.0. Other text is printed in the code pages of Rongta's command set
    /// (see [`codepage`]), which was not tested on the RP332, and the page
    /// then ends with `ESC @`, so that the next receipt finds neither another
    /// code page nor Chinese mode switched off. A character that
    /// [`TestPage::check`] refuses becomes `?`.
    pub fn encode(&self) -> Vec<u8> {
        let mut pages = TextEncoder::default();
        let mut plain = true;
        let mut encoded = |text: &str| {
            let mut bytes = Vec::with_capacity(text.len());
            pages.push(&mut bytes, text);
            plain &= bytes.is_ascii();
            bytes.push(b'\n');
            bytes
        };
        let mut esc = EscPos::new();
        esc.init();
        esc.align(if self.align_center {
            rongta_escpos::Align::Center
        } else {
            rongta_escpos::Align::Left
        });
        esc.bold(self.bold)
            .size(self.width, self.height)
            .raw(&encoded(&self.title));
        esc.size(1, 1).bold(false).raw(&encoded(&self.subtitle));
        esc.line("========================")
            .align(rongta_escpos::Align::Left);
        for line in self.body.lines() {
            esc.raw(&encoded(line));
        }
        esc.feed(self.feed);
        if self.cut {
            esc.cut(CutMode::Partial);
        }
        if !plain {
            esc.init();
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
    /// When [`App::status_raw`] was read.
    pub status_at: Option<SystemTime>,
    pub settings: PrinterSettings,
    pub settings_dir: PathBuf,
    pub log: Vec<LogEntry>,
    pub timeout: Duration,
    pub last_error: Option<String>,
    pub dirty: bool,
    pub test_page: TestPage,
    /// Problems found when the current settings were loaded (values of a
    /// saved profile that were skipped). Front ends should show them. See
    /// [`App::profile_problem`] for what they mean for the next save.
    pub load_warnings: Vec<String>,
    /// The profile file the settings were loaded from or last saved to.
    loaded: Option<Profile>,
    /// The settings replace the whole profile on purpose (an import or a
    /// reset), so a save takes over nothing from the file.
    replace_all: bool,
    /// The port whose unsaved settings are kept while it is disconnected.
    edited_port: Option<String>,
}

/// What a save did ([`App::save_profile`], [`App::save_default_profile`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedProfile {
    /// The file that now holds the settings.
    pub path: PathBuf,
    /// A copy of the earlier file (`<name>.bak-N`), kept because it held
    /// something the settings do not carry: lines that could not be loaded,
    /// or a file that was not the one loaded. Front ends should name it.
    pub copy: Option<PathBuf>,
    /// Settings that another program had changed in the file since it was
    /// loaded and this program had not. The changed values were kept and are
    /// now in [`App::settings`].
    pub taken_over: Vec<&'static str>,
}

impl App {
    /// New application; settings are kept in `settings_dir` (one INI per port).
    pub fn new(settings_dir: impl Into<PathBuf>) -> Self {
        App {
            printers: Vec::new(),
            selected: None,
            status: None,
            status_raw: None,
            status_at: None,
            settings: PrinterSettings::default(),
            settings_dir: settings_dir.into(),
            log: vec![LogEntry::info("Ready")],
            timeout: DEFAULT_TIMEOUT,
            last_error: None,
            dirty: false,
            test_page: TestPage::default(),
            load_warnings: Vec::new(),
            loaded: None,
            replace_all: false,
            edited_port: None,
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
    /// The selected printer stays selected as long as it is connected, and its
    /// settings (including unsaved edits) are left untouched. When the selected
    /// printer is gone the selection is cleared instead of moving to another
    /// printer. If it had unsaved edits, it is selected again with those
    /// edits as soon as a later refresh finds it. Otherwise, without a
    /// previous selection, a printer is selected automatically only when it
    /// is the only one connected and there are no unsaved edits; with
    /// several printers the caller must choose.
    ///
    /// A printer can get another port name while it stays connected: its
    /// serial number stops identifying it when a second printer with the
    /// same one is connected, and so does its USB instance when another model
    /// has the same one. It stays selected and keeps unsaved edits.
    ///
    /// When the printers cannot be listed and none was selected, the default
    /// profile is loaded before the error is returned, so a caller that goes
    /// on without a printer works on the saved default settings.
    pub fn refresh(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        let previous = self.selected_printer().cloned();
        self.printers = match backend.printers() {
            Ok(printers) => printers,
            Err(e) => {
                if previous.is_none() && !self.dirty {
                    self.settings = self.default_settings_or_defaults();
                }
                return Err(e);
            }
        };
        let count = self.printers.len();
        self.log.push(LogEntry::info(format!(
            "Found {count} printer{}",
            if count == 1 { "" } else { "s" }
        )));
        match previous {
            Some(old) => match self.position_of_device(&old) {
                // Same printer: keep its settings and any unsaved edits.
                Some(index) => {
                    self.selected = Some(index);
                    let now = &self.printers[index];
                    if now.usb_port != old.usb_port || !same_path(now, &old) {
                        // It was reconnected since the status was read.
                        self.clear_status();
                    }
                    let name = self.printers[index].port_name.clone();
                    if name != old.port_name {
                        self.log.push(LogEntry::info(format!(
                            "{} is now identified as {name}",
                            old.port_name
                        )));
                        if !self.dirty {
                            self.load_selected();
                        }
                    }
                }
                None => {
                    let silent = self
                        .printers
                        .iter()
                        .any(|p| p.id_query_failed && same_path(p, &old));
                    let name = old.port_name;
                    self.selected = None;
                    self.clear_status();
                    self.log.push(LogEntry::info(if silent {
                        format!(
                            "The printer at the USB connection of {name} did not answer its ID \
                             request, so it may be another one. Refresh again to find {name}"
                        )
                    } else {
                        format!("{name} is no longer connected")
                    }));
                    if self.dirty {
                        self.log
                            .push(LogEntry::info("Unsaved setting changes were kept"));
                        self.edited_port = Some(name);
                    } else {
                        self.settings = self.default_settings_or_defaults();
                    }
                }
            },
            None => {
                if !self.dirty {
                    self.edited_port = None;
                }
                let returned = self
                    .edited_port
                    .as_deref()
                    .and_then(|port| self.position_of(port));
                if let Some(index) = returned {
                    // Its edits are still in memory, so nothing is loaded.
                    self.selected = Some(index);
                    self.clear_status();
                    self.edited_port = None;
                    self.log.push(LogEntry::info(format!(
                        "{} is connected again with its unsaved setting changes",
                        self.printers[index].port_name
                    )));
                } else if count == 1 && !self.dirty {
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

    fn position_of(&self, port: &str) -> Option<usize> {
        self.printers.iter().position(|p| p.port_name == port)
    }

    /// The position of `old` in the current list: the printer at the same USB
    /// connection unless its serial number shows that it is another one, else
    /// the printer with the same port name.
    ///
    /// The connection comes first because a port name can pass from one
    /// printer to another while both are connected: two models can share a
    /// USB instance, and a printer that did not answer its ID request is
    /// named after its USB instance only until it answers.
    fn position_of_device(&self, old: &UsbPrinter) -> Option<usize> {
        let same_device = |p: &UsbPrinter| {
            same_path(p, old)
                && (p.port_name == old.port_name
                    // Only its connection was known, and that is the same.
                    || old.id_query_failed
                    || (!p.id_query_failed && p.serial_id() == old.serial_id()))
        };
        self.printers
            .iter()
            .position(same_device)
            .or_else(|| self.position_of(&old.port_name))
    }

    fn clear_status(&mut self) {
        self.status = None;
        self.status_raw = None;
        self.status_at = None;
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
        self.clear_status();
        self.load_selected();
    }

    /// Load the saved settings of the selected printer again and drop
    /// unsaved edits.
    pub fn reload_settings(&mut self) -> Result<(), String> {
        self.require_printer()?;
        self.load_selected();
        Ok(())
    }

    /// Load the profile of the selected printer, else the default profile,
    /// else the built-in defaults.
    fn load_selected(&mut self) {
        let profile = self
            .selected_printer()
            .and_then(|p| self.load_profile(&p.port_name));
        self.settings = match profile {
            Some(profile) => self.take_profile(profile),
            None => self.default_settings_or_defaults(),
        };
        self.edited_port = None;
        self.dirty = false;
        if let Some(other) = self.other_identity_profile() {
            self.log.push(LogEntry::info(format!(
                "No settings are saved for {}. {} holds settings saved under another name of this \
                 printer, or of another printer with the same serial number. They were not loaded.",
                self.selected_printer().map_or("", |p| &p.port_name),
                other.path.display()
            )));
        }
    }

    /// A profile saved for the selected printer under its other name, when
    /// it has none under the current one: a printer is named after its serial
    /// number, but after its USB connection while another printer with the
    /// same serial number is connected, and that name is longer while another
    /// model has the same USB instance. The profile can belong to that other
    /// printer, so it is not loaded unless the user says so
    /// ([`App::use_profile`]).
    pub fn other_identity_profile(&self) -> Option<Profile> {
        let printer = self.selected_printer()?;
        if self.load_profile(&printer.port_name).is_some() {
            return None;
        }
        let names = [
            printer.serial_id(),
            Some(printer.instance_id()),
            // instance_id() includes the USB ID while another model has the
            // same USB instance.
            Some(DeviceId::instance(&printer.instance)),
        ];
        names
            .into_iter()
            .flatten()
            .map(|id| id.port_name())
            .filter(|name| *name != printer.port_name)
            .filter_map(|name| read_profile(&self.settings_dir.join(settings_file_name(&name))))
            .find(|p| matches!(p.state, ProfileState::Complete | ProfileState::Partial))
    }

    /// Use the settings of `profile`, read from another file, as unsaved
    /// changes.
    pub fn use_profile(&mut self, profile: Profile) {
        self.settings = self.take_profile(profile);
        // The user chose all of these values, so a save must not mix them
        // with those of a file that another program writes meanwhile.
        self.replace_all = true;
        self.dirty = true;
    }

    /// Use a loaded profile: record (and log) its warnings and return its
    /// settings.
    pub fn take_profile(&mut self, profile: Profile) -> PrinterSettings {
        for warning in &profile.warnings {
            self.log.push(LogEntry::error(warning.clone()));
        }
        for note in &profile.notes {
            self.log.push(LogEntry::info(note.clone()));
        }
        self.load_warnings.clone_from(&profile.warnings);
        self.replace_all = false;
        let settings = profile.settings.clone();
        self.loaded = Some(profile);
        settings
    }

    /// The profile the current settings came from, when it was not loaded
    /// whole ([`Profile::state`], [`Profile::problem`]). `None` after a
    /// successful save, or once [`App::load_warnings`] was cleared.
    ///
    /// Nothing is lost when a front end saves all the same: the file is
    /// copied first, and a save is refused while a file cannot be read. But
    /// the settings then hold defaults in place of the values that were not
    /// loaded, so a front end should say so first.
    pub fn profile_problem(&self) -> Option<&Profile> {
        self.loaded
            .as_ref()
            .filter(|p| p.state != ProfileState::Complete && !self.load_warnings.is_empty())
    }

    /// The file the current settings were loaded from or last saved to;
    /// `None` for the built-in defaults.
    pub fn settings_source(&self) -> Option<&Path> {
        self.loaded.as_ref().map(|p| p.path.as_path())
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

    /// The default profile, or the built-in defaults; records its warnings.
    fn default_settings_or_defaults(&mut self) -> PrinterSettings {
        match self.load_default_profile() {
            Some(profile) => self.take_profile(profile),
            None => {
                self.load_warnings.clear();
                self.loaded = None;
                self.replace_all = false;
                PrinterSettings::default()
            }
        }
    }

    /// [`App::save_default_profile`] without its report.
    pub fn save_default_settings(&mut self) -> Result<(), String> {
        self.save_default_profile().map(drop)
    }

    /// Store the current settings as the default profile, used for printers
    /// without a profile of their own. Does not count as saving the settings
    /// of a selected printer.
    pub fn save_default_profile(&mut self) -> Result<SavedProfile, String> {
        // The edits of a disconnected printer are still to be saved for it.
        let own = self.selected_printer().is_none() && self.edited_port.is_none();
        let saved = self.store(self.default_profile_path(), own)?;
        self.log.push(LogEntry::success(format!(
            "Saved default profile to {}",
            saved.path.display()
        )));
        Ok(saved)
    }

    /// [`App::save_profile`] without its report.
    pub fn save_settings(&mut self) -> Result<(), String> {
        self.save_profile().map(drop)
    }

    /// Persist the current settings for the selected printer.
    ///
    /// No earlier value is lost without a trace:
    /// * the new file replaces the old one only after it was written whole;
    /// * a file that was not loaded whole, or that is not the one that was
    ///   loaded, is copied first ([`SavedProfile::copy`]);
    /// * a setting that another program changed in the file since it was
    ///   loaded, or since there was no file yet, keeps that value unless it
    ///   was changed here as well ([`SavedProfile::taken_over`]), except
    ///   after an import or a reset ([`App::replace_settings`],
    ///   [`App::reset_settings`]), where the file is copied instead;
    /// * a save in another program at the same moment is waited for, for a
    ///   few seconds at most;
    /// * a file that exists but cannot be read is not replaced (an error);
    /// * settings that are defaults only because the default profile, or the
    ///   file of an earlier version, could not be read are not saved under
    ///   the printer's name (an error, except after an import or a reset).
    pub fn save_profile(&mut self) -> Result<SavedProfile, String> {
        let port = self.require_printer()?.port_name.clone();
        let saved = self.store(self.settings_path(&port), true)?;
        self.log.push(LogEntry::success(format!(
            "Saved settings to {}",
            saved.path.display()
        )));
        Ok(saved)
    }

    /// Write the settings to `path`. `own` says that this is the file the
    /// settings belong to, not another printer's or the default profile.
    fn store(&mut self, path: PathBuf, own: bool) -> Result<SavedProfile, String> {
        let mut settings = self.settings.clone();
        let mut taken_over = Vec::new();
        let mut text = String::new();
        if let Some(source) = self
            .loaded
            .as_ref()
            .filter(|p| own && !self.replace_all && p.path != path)
            .filter(|p| p.state == ProfileState::Unreadable)
        {
            // The new file would be used from then on, so nobody would see
            // again that the values of the other one are missing in it.
            return Err(format!(
                "nothing was saved, because {} would then hold default values in place of those in \
                 {}, which could not be read. Close the program that uses that file, or move it to \
                 another folder, then load the settings again",
                path.display(),
                source.path.display()
            ));
        }
        let loaded = self.loaded.as_ref().filter(|p| own && p.path == path);
        // What the settings were before they were changed here. When the
        // printer had no file yet, they came from the default profile, the
        // file of an earlier version or the built-in defaults.
        let defaults = PrinterSettings::default();
        let base = match &self.loaded {
            _ if !own || self.replace_all => None,
            None => Some(&defaults),
            Some(p) => (p.state == ProfileState::Complete).then_some(&p.settings),
        };
        let copy = user_files::update(&self.settings_dir, &path, |old| {
            let keep_old = match old {
                None => false,
                Some(old) => match loaded {
                    Some(loaded)
                        if loaded.state != ProfileState::Unreadable && loaded.raw == old =>
                    {
                        loaded.state == ProfileState::Partial
                    }
                    _ => {
                        let now = DecodedProfile::new(old);
                        match base {
                            Some(base) if now.state == ProfileState::Complete => {
                                taken_over = take_over(&mut settings, base, &now.settings);
                                false
                            }
                            _ => {
                                now.state != ProfileState::Empty
                                    && old != settings.to_ini().as_bytes()
                            }
                        }
                    }
                },
            };
            text = settings.to_ini();
            Ok(user_files::Replacement {
                text: text.clone(),
                keep_old,
            })
        })?;
        if let Some(copy) = &copy {
            self.log.push(LogEntry::info(format!(
                "Kept the earlier settings file as {} because it held values that were not loaded",
                copy.display()
            )));
        }
        if !taken_over.is_empty() {
            self.log.push(LogEntry::info(format!(
                "Another program had changed {} since the settings were loaded. Its values were kept",
                taken_over.join(", ")
            )));
        }
        if own {
            self.settings = settings.clone();
            self.loaded = Some(Profile {
                settings,
                path: path.clone(),
                warnings: Vec::new(),
                notes: Vec::new(),
                state: ProfileState::Complete,
                raw: text.into_bytes(),
            });
            self.load_warnings.clear();
            self.replace_all = false;
            self.edited_port = None;
            self.dirty = false;
        }
        Ok(SavedProfile {
            path,
            copy,
            taken_over,
        })
    }

    /// Replace all settings, for example with an imported file. Not saved
    /// yet.
    pub fn replace_settings(&mut self, settings: PrinterSettings) {
        self.settings = settings;
        self.replace_all = true;
        self.dirty = true;
    }

    pub fn set_setting(&mut self, id: &str, value: SettingValue) -> Result<(), String> {
        self.settings.set(id, value)?;
        self.dirty = true;
        Ok(())
    }

    /// Set every setting to its built-in default. Not saved yet.
    pub fn reset_settings(&mut self) {
        self.replace_settings(PrinterSettings::default());
    }

    /// A message for users who come from Wrongta 0.3.0 or earlier and whose
    /// saved settings are still in the old folder (see
    /// [`old_profile_folder`]). `None` when there is nothing to say.
    pub fn old_profiles_notice(&self) -> Option<String> {
        let old = old_profile_folder(&self.settings_dir)?;
        Some(format!(
            "There are no saved settings in {new} yet, but {old} holds settings of Wrongta 0.3.0 or \
             earlier, which are no longer read. To keep them, copy the .ini files from {old} to {new} \
             and start Wrongta again.",
            new = self.settings_dir.display(),
            old = old.display()
        ))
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
        let conn = backend.open_with_timeout(self.require_printer()?, self.timeout)?;
        self.log_notice(conn.as_ref());
        Ok(conn)
    }

    fn log_notice(&mut self, conn: &dyn Connection) {
        self.log.extend(conn.notice().map(LogEntry::error));
    }

    /// Refuse to change what is stored in a printer that is not connected by
    /// USB: a network printer or a Windows queue.
    fn refuse_stored_changes(&self) -> Result<(), String> {
        let printer = self.require_printer()?;
        let reason = if net::is_network_printer(printer) {
            "this was never tried over a network"
        } else if raw_queue::is_queue_printer(printer) {
            "a print queue does not say which printer it belongs to"
        } else {
            return Ok(());
        };
        Err(format!(
            "Settings and logos stored in a printer can only be changed over USB, because {reason}. \
             Nothing was sent. Connect the printer to this computer by USB."
        ))
    }

    /// Refuse data that must not reach the selected printer.
    fn check_data(&self, data: &[u8]) -> Result<(), String> {
        let report = check_data(data)?;
        if report.has(guard::Class::Configuration) || report.has(guard::Class::NvWrite) {
            self.refuse_stored_changes()?;
        }
        Ok(())
    }

    /// Send `data` to the selected printer in one write.
    ///
    /// Refused before the printer is opened: no data at all, and data in
    /// which the printer can take `1F 77` for a command (see
    /// [`guard::Class::Forbidden`]). The pair is allowed inside an image or a
    /// code. Data that changes stored settings or logos is refused unless the
    /// printer is connected by USB.
    ///
    /// Nothing else is refused here. A front end that sends data from outside
    /// the program must follow [`guard::Report::policy`] itself.
    pub fn write(&mut self, backend: &mut dyn Backend, data: &[u8]) -> Result<(), String> {
        self.write_logged_as(backend, data, format_hex(data))
    }

    /// [`App::write`] for data that holds a secret, for example the password
    /// in a Wi-Fi QR code: the log names only its size.
    pub fn write_private(&mut self, backend: &mut dyn Backend, data: &[u8]) -> Result<(), String> {
        let entry = format!("TX {} bytes (not shown, they hold a password)", data.len());
        self.write_logged_as(backend, data, entry)
    }

    fn write_logged_as(
        &mut self,
        backend: &mut dyn Backend,
        data: &[u8],
        entry: String,
    ) -> Result<(), String> {
        self.check_data(data)?;
        let queue = raw_queue::is_queue_printer(self.require_printer()?);
        let mut conn = self.open(backend)?;
        // The timeout covers the whole write, and once the printer's buffer
        // is full a tall image is accepted only as fast as it prints. Data
        // below 16 KiB keeps exactly the configured timeout.
        let extra = Duration::from_secs((data.len() / (16 * 1024)) as u64);
        if !extra.is_zero() {
            conn.set_timeout(self.timeout.saturating_add(extra));
        }
        conn.write_all(data).map_err(|e| {
            // A queue cancels what it did not take, and says so itself.
            if extra.is_zero() || queue {
                format!("write failed: {e}")
            } else {
                format!(
                    "write failed: {}. The printer may still be waiting for image data. Switch it \
                     off and on before anything else is printed.",
                    e.trim_end_matches('.')
                )
            }
        })?;
        self.log.push(LogEntry::sent(entry));
        Ok(())
    }

    /// Send `data` (checked like in [`App::write`]) and return what the
    /// printer answers, at most 4 KiB. The first part must arrive within
    /// `wait`. Reading ends when nothing follows for 200 ms.
    ///
    /// Many commands have no answer, and a printer can take an unknown one
    /// for text and print it.
    pub fn query_raw(
        &mut self,
        backend: &mut dyn Backend,
        data: &[u8],
        wait: Duration,
    ) -> Result<Vec<u8>, String> {
        const MOST: usize = 4096;
        const PAUSE: Duration = Duration::from_millis(200);
        self.check_data(data)?;
        let mut conn = self.open(backend)?;
        conn.drain_input()?;
        let mut answer = conn
            .query(data, wait)
            .map_err(|e| format!("query failed: {e}"))?;
        self.log.push(LogEntry::sent(format_hex(data)));
        if answer.is_empty() {
            return Err("The printer sent no answer.".into());
        }
        while answer.len() < MOST {
            match conn.read_more(PAUSE) {
                Ok(more) if more.is_empty() => break,
                Ok(more) => answer.extend(more),
                Err(e) => {
                    // What has arrived is still worth showing.
                    self.log.push(LogEntry::error(format!("reading stopped: {e}")));
                    break;
                }
            }
        }
        answer.truncate(MOST);
        self.log.push(LogEntry::received(hex_text(&answer)));
        Ok(answer)
    }

    /// Open the cash drawer at `pin` 2 or 5 of the drawer connector. Pin 2
    /// gets exactly the pulse of the driver's cash drawer setting. No
    /// `ESC @`, so the printer's modes stay as they are.
    ///
    /// The command and pin 5 come from the ESC/POS specification. Neither
    /// pin was tested on the RP332 with this function.
    pub fn open_drawer(&mut self, backend: &mut dyn Backend, pin: u8) -> Result<(), String> {
        if !matches!(pin, 2 | 5) {
            return Err(format!("a cash drawer is connected to pin 2 or 5, not {pin}"));
        }
        // ESC p counts in units of 2 ms: 50 ms on, 510 ms off.
        let mut esc = EscPos::new();
        esc.kick_drawer(pin, 0x19, 0xFF);
        self.write(backend, esc.as_bytes())
    }

    /// Beep with the bytes of the driver's buzzer setting `kind`. Not tested
    /// on the RP332 with this function.
    pub fn beep(&mut self, backend: &mut dyn Backend, kind: Beep) -> Result<(), String> {
        let value = match kind {
            Beep::Short => 1,
            Beep::Long => 2,
        };
        let data = rongta_settings::escpos_command("buzzer", value, &self.settings)
            .ok_or("the buzzer command is not available")?;
        self.write(backend, &data)
    }

    /// Replace all stored logos on the selected printer. Only over USB.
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

    /// Clear the stored logos by replacing them with one blank image. Only
    /// over USB.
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
        let printer = self
            .require_printer()
            .map_err(StoredLogoError::NotSent)?
            .clone();
        self.refuse_stored_changes()
            .map_err(StoredLogoError::NotSent)?;
        let mut conn = self.open(backend).map_err(StoredLogoError::NotSent)?;
        const NOT_READY: &str = "The printer is not ready, so nothing was sent.";
        let status = logo_readiness(conn.as_mut(), self.timeout, pause)
            .map_err(|cause| StoredLogoError::NotSent(format!("{NOT_READY} {cause}")))?;
        if !PrinterStatus::from_byte(status).online {
            return Err(StoredLogoError::NotSent(format!(
                "{NOT_READY} The printer is offline."
            )));
        }
        // The answer can take seconds, in which a print job can start. Its
        // data would end up in the images.
        conn.check_idle()
            .map_err(|cause| StoredLogoError::NotSent(format!("{NOT_READY} {cause}")))?;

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
        let result = wait_for_logo_status(backend, &printer, conn, wait, pause);
        self.log
            .push(LogEntry::sent(format!("Sent {description}.")));
        result.map_err(StoredLogoError::Unconfirmed)
    }

    pub fn print_test(&mut self, backend: &mut dyn Backend) -> Result<(), String> {
        self.test_page.check()?;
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
    /// tool waits 100 ms after each write). Only on an explicit user action,
    /// and only over USB.
    pub fn apply_group(
        &mut self,
        backend: &mut dyn Backend,
        group: rongta_settings::ConfigGroup,
    ) -> Result<(), String> {
        self.refuse_stored_changes()?;
        let frames = self.settings.group_frames(group)?;
        for f in &frames {
            rongta_escpos::rp332::check_frame(f).map_err(|e| e.to_string())?;
        }
        let mut conn = self.open(backend)?;
        for (i, f) in frames.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(Duration::from_millis(100));
            }
            conn.write_all(f).map_err(|e| match i {
                0 => format!("write failed: {e}"),
                _ => format!(
                    "Frame {} of {} failed after {i} were sent: {}. The group is only partly \
                     applied. Apply it again.",
                    i + 1,
                    frames.len(),
                    e.trim_end_matches('.')
                ),
            })?;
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

    /// Ask for the cutter count and mileage (`1F 1B 1F 19 00 02`). Returns
    /// the raw answer and logs it as hex, with its values when
    /// [`parse_cutter_counter`] finds any.
    pub fn query_cutter_counter(&mut self, backend: &mut dyn Backend) -> Result<Vec<u8>, String> {
        let frame = rongta_escpos::rp332::cutter_counter_query();
        let mut conn = self.open(backend)?;
        let _ = conn.drain_input();
        let reply = conn
            .query(&frame, self.timeout)
            .map_err(|e| format!("query failed: {e}"))?;
        self.log.push(LogEntry::sent(format_hex(&frame)));
        if reply.is_empty() {
            return Err("The printer sent no cutter count.".into());
        }
        self.log.push(LogEntry::received(hex_text(&reply)));
        if let Some((cuts, metres)) = parse_cutter_counter(&reply) {
            self.log.push(LogEntry::info(format!(
                "Cutter count: {cuts} cuts, {metres:.2} m of paper. The meaning of the answer is \
                 not confirmed on the RP332, so compare it with the self-test page."
            )));
        }
        Ok(reply)
    }

    /// Query all four status registers.
    ///
    /// Each request is sent after discarding pending input, and its answer
    /// must be exactly one byte with the fixed bit pattern of a `DLE EOT`
    /// answer; anything else is retried once, and the next register is read
    /// all the same. A timeout or another I/O error ends the query: all four
    /// answers look alike, so a late one would be taken for the answer of
    /// the next register. The raw bytes that were received are kept in
    /// [`App::status_raw`]. The decoded report is stored and returned only
    /// when all four registers answered.
    pub fn query_status(&mut self, backend: &mut dyn Backend) -> Result<StatusReport, String> {
        let mut conn = backend.open_for_status(self.require_printer()?, self.timeout)?;
        self.log_notice(conn.as_ref());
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
                Err(failure) => {
                    let msg = format!("status request {request} failed: {failure}");
                    self.log.push(LogEntry::error(msg.clone()));
                    failures.push(msg);
                    if matches!(failure, StatusFailure::Io(_)) {
                        break;
                    }
                }
            }
        }
        self.status_raw = Some(raw);
        self.status_at = Some(SystemTime::now());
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

/// The two beeps of the driver's buzzer setting, see [`App::beep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Beep {
    Short,
    Long,
}

/// Refuse data that must not reach any printer. Returns what else is in it.
fn check_data(data: &[u8]) -> Result<guard::Report, String> {
    if data.is_empty() {
        return Err("There is nothing to send.".into());
    }
    let report = guard::inspect(data);
    let forbidden = report
        .findings()
        .iter()
        .find(|f| f.class == guard::Class::Forbidden);
    if let Some(finding) = forbidden {
        return Err(format!(
            "Nothing was sent. The bytes 1F 77 at byte {} are a command of other models (Wi-Fi or \
             76 mm paper mode) and must not reach an RP332.",
            finding.offset
        ));
    }
    Ok(report)
}

/// Sent bytes as hex for the log, with the prefix `TX`.
pub fn format_hex(data: &[u8]) -> String {
    format!("TX {}", hex_text(data))
}

/// Bytes as hex for the log, `1B 40 0A`. Longer data ends with ` ...` after
/// the first 53 bytes.
pub fn hex_text(data: &[u8]) -> String {
    const MOST: usize = 53;
    let mut out = data
        .iter()
        .take(MOST)
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    if data.len() > MOST {
        out.push_str(" ...");
    }
    out
}

/// The number of cuts and the paper mileage in metres in an answer to the
/// cutter counter query. `None` when the answer has no such values.
///
/// The layout (cuts in bytes 6 to 9, metres as a 32-bit float in bytes 10 to
/// 13, both big-endian) was read from the code of Rongta's PrinterTool
/// V2.59.0. It has not been compared with a real answer.
pub fn parse_cutter_counter(reply: &[u8]) -> Option<(u32, f32)> {
    let cuts = u32::from_be_bytes(*reply.get(6..)?.first_chunk()?);
    let metres = f32::from_be_bytes(*reply.get(10..)?.first_chunk()?);
    (metres.is_finite() && metres >= 0.0).then_some((cuts, metres))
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

/// Why a status register was not read.
enum StatusFailure {
    /// Nothing arrived, so an answer can still come.
    Io(String),
    /// Something else than a status answer arrived.
    Invalid(String),
}

impl std::fmt::Display for StatusFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) | Self::Invalid(message) => f.write_str(message),
        }
    }
}

/// Send `DLE EOT request` and return the validated answer byte.
fn query_status_register(
    conn: &mut dyn Connection,
    request: u8,
    timeout: Duration,
) -> Result<u8, StatusFailure> {
    let mut esc = EscPos::new();
    esc.status_request(request);
    let mut last = String::new();
    for _ in 0..STATUS_ATTEMPTS {
        // A late answer to an earlier, timed-out request or an automatic
        // status packet would otherwise be read as this request's answer.
        conn.drain_input().map_err(StatusFailure::Io)?;
        let answer = conn
            .query(esc.as_bytes(), timeout)
            .map_err(StatusFailure::Io)?;
        match validate_status_answer(&answer) {
            Ok(byte) => return Ok(byte),
            Err(e) => last = e,
        }
    }
    Err(StatusFailure::Invalid(last))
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
/// Only ASCII hex digits are accepted (no signs, no `0x` prefixes). Every
/// byte is two digits, and a separator cannot stand inside a byte: `"1B 4 1"`
/// is an error and not `1B 41`, which would be another command.
pub fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    let separator = |c: char| c.is_whitespace() || c == ',';
    for (pos, c) in s.chars().enumerate() {
        // Accepts only ASCII 0-9, a-f and A-F.
        if !separator(c) && !c.is_ascii_hexdigit() {
            return Err(format!("invalid hex digit {c:?} at position {}", pos + 1));
        }
    }
    // A hex digit is < 16, so it fits in a u8.
    let value = |digit: u8| char::from(digit).to_digit(16).unwrap_or(0) as u8;
    let mut bytes = Vec::with_capacity(s.len() / 2);
    let mut position = 1;
    for group in s.split(separator) {
        let (pairs, rest) = group.as_bytes().as_chunks::<2>();
        if let [last] = rest {
            let shown: String = group.chars().take(12).collect();
            let more = if shown.len() < group.len() { "..." } else { "" };
            return Err(format!(
                "\"{shown}{more}\" at position {position} has an odd number of digits; write every \
                 byte with two digits, such as 0{}",
                char::from(*last)
            ));
        }
        bytes.extend(pairs.iter().map(|[hi, lo]| (value(*hi) << 4) | value(*lo)));
        // The group and the separator after it, both counted in characters.
        position += group.len() + 1;
    }
    Ok(bytes)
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

/// How much of a saved profile file was loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileState {
    /// Every setting in the file was loaded.
    Complete,
    /// The file holds no setting at all, as after a power failure during a
    /// save of version 0.4.0 or earlier.
    Empty,
    /// Something in the file could not be used, or a newer version of Wrongta
    /// wrote it. The settings that are missing have their default.
    Partial,
    /// The file exists but nothing could be read. Every setting has its
    /// default, and a save is refused while this lasts.
    Unreadable,
}

/// False for a network printer and for a Windows queue.
pub(crate) fn is_usb_printer(printer: &UsbPrinter) -> bool {
    !net::is_network_printer(printer) && !raw_queue::is_queue_printer(printer)
}

/// Whether two records describe the same USB connection.
fn same_path(a: &UsbPrinter, b: &UsbPrinter) -> bool {
    rongta_usb::normalize_device_key(&a.path) == rongta_usb::normalize_device_key(&b.path)
}

/// A saved settings profile.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    pub settings: PrinterSettings,
    /// The file it was read from.
    pub path: PathBuf,
    /// What could not be used, mostly one line of the file each. Those
    /// settings have their default. With more than 100, the last one gives
    /// the number of the others.
    pub warnings: Vec<String>,
    /// Lines that were skipped on purpose because the Windows queue keeps
    /// those settings now. Nothing is wrong with the file.
    pub notes: Vec<String>,
    pub state: ProfileState,
    /// The content the settings were decoded from.
    raw: Vec<u8>,
}

impl Profile {
    /// What happened to the file and what a save does, for the user. `None`
    /// when it was loaded whole.
    pub fn problem(&self) -> Option<String> {
        let path = self.path.display();
        match self.state {
            ProfileState::Complete => None,
            ProfileState::Empty => Some(format!(
                "The settings file {path} is empty, so the default settings are used."
            )),
            ProfileState::Partial => Some(format!(
                "Not everything in {path} could be loaded. The settings that are missing show \
                 their defaults. Saving replaces the file and keeps a copy of it."
            )),
            ProfileState::Unreadable => Some(format!(
                "The settings file {path} could not be read, so all settings show their \
                 defaults. It is not replaced while it cannot be read. Close the program that \
                 uses it, or move it to another folder, then load the settings again."
            )),
        }
    }
}

/// The settings in the bytes of a profile file.
struct DecodedProfile {
    settings: PrinterSettings,
    problems: Vec<String>,
    notes: Vec<String>,
    state: ProfileState,
}

impl DecodedProfile {
    fn new(raw: &[u8]) -> Self {
        // A power failure can leave a file of NUL bytes.
        let blank = raw.iter().all(|b| *b == 0 || b.is_ascii_whitespace());
        let (mut text, mut problems) = if blank {
            Default::default()
        } else {
            profile_text(raw)
        };
        let cut_off = cut_off_line(&text);
        if let Some(line) = cut_off {
            if !text.ends_with('\n') {
                // The end of this value is missing too.
                text.truncate(text.rfind('\n').map_or(0, |at| at + 1));
            }
            problems.push(format!(
                "line {line}: the file ends here, probably because a save was interrupted, and the \
                 settings after it are missing"
            ));
        }
        let loaded = PrinterSettings::load_ini(&text);
        // A file without settings is reported as empty, below.
        let unusable = loaded.problems.into_iter().filter(|p| p != NO_SETTINGS);
        problems.extend(unusable.map(|p| {
            if is_about_a_value(&p) {
                format!("{p}; that value was not loaded")
            } else {
                p
            }
        }));
        let has_setting = text
            .lines()
            .any(|line| ini_key(line).is_some());
        let state = if !problems.is_empty() {
            ProfileState::Partial
        } else if has_setting {
            ProfileState::Complete
        } else {
            ProfileState::Empty
        };
        DecodedProfile {
            settings: loaded.settings,
            problems,
            notes: loaded.notes,
            state,
        }
    }
}

/// Whether a problem of [`rongta_settings::ini::load`] is about the value on
/// one line, and not about a section header, the format of the file or the
/// number of further problems.
fn is_about_a_value(problem: &str) -> bool {
    let what = problem
        .strip_prefix("line ")
        .and_then(|rest| rest.split_once(": "))
        .map(|(_, what)| what);
    what.is_some_and(|w| !w.starts_with("unknown section") && !w.starts_with("expected [section]"))
}

fn is_ini_comment(line: &str) -> bool {
    line.trim_start().starts_with([';', '#'])
}

/// The key of a `key=value` line.
fn ini_key(line: &str) -> Option<&str> {
    let (key, _) = line.split_once('=')?;
    (!is_ini_comment(line)).then(|| key.trim())
}

/// The last line of a file that a save left unfinished. Until version 0.4.0
/// a save wrote into the file itself, so a full disk or a crash could cut it
/// off, and the missing settings would silently have their defaults. A save
/// writes every setting and ends with an empty line. A file that somebody
/// shortened on purpose usually has that line, or no format comment.
fn cut_off_line(text: &str) -> Option<usize> {
    let written_by_save = text.starts_with(rongta_settings::ini::FORMAT_MARKER);
    let finished = ["\n\n", "\n\r\n"].iter().any(|end| text.ends_with(end));
    if !written_by_save || finished {
        return None;
    }
    let keys: Vec<&str> = text.lines().filter_map(ini_key).collect();
    let missing = |d: &rongta_settings::SettingDef| {
        !d.in_queue() && !keys.iter().any(|key| key.eq_ignore_ascii_case(d.id))
    };
    // Without any key the file is reported as empty.
    (!keys.is_empty() && rongta_settings::SETTING_DEFS.iter().any(missing))
        .then(|| text.lines().count())
}

/// The text of a profile file: UTF-8, or UTF-16 with a byte order mark as
/// Windows PowerShell and Notepad's "Unicode" write it. Lines that hold
/// other bytes, such as an accented letter in a file saved as ANSI, are left
/// out and reported, so only those values are not loaded.
fn profile_text(raw: &[u8]) -> (String, Vec<String>) {
    fn utf16(bytes: &[u8], unit: fn([u8; 2]) -> u16) -> (String, bool) {
        let (units, rest) = bytes.as_chunks::<2>();
        let units: Vec<u16> = units.iter().map(|u| unit(*u)).collect();
        let mut text = String::from_utf16_lossy(&units);
        if !rest.is_empty() {
            // Half a character: the file was cut off.
            text.push(char::REPLACEMENT_CHARACTER);
        }
        let valid = rest.is_empty() && String::from_utf16(&units).is_ok();
        (text, valid)
    }
    let (text, valid) = match raw {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => {
            let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
            match std::str::from_utf8(raw) {
                Ok(text) => (text.to_string(), true),
                Err(_) => (String::from_utf8_lossy(raw).into_owned(), false),
            }
        }
    };
    if valid {
        return (text, Vec::new());
    }
    let mut problems = Vec::new();
    let mut lines = Vec::new();
    for (index, line) in text.split('\n').enumerate() {
        if !line.contains(char::REPLACEMENT_CHARACTER) {
            lines.push(line);
            continue;
        }
        // An empty line keeps the line numbers of later messages right.
        lines.push("");
        if !is_ini_comment(line) {
            let what = ini_key(line).and_then(def).map_or("the line", |def| def.id);
            problems.push(format!(
                "line {}: {what} holds a character that is not saved as UTF-8; that value was not \
                 loaded",
                index + 1
            ));
        }
    }
    (lines.join("\n"), problems)
}

/// Give `settings` the values of `theirs` that differ from `base` where
/// `settings` still has the value of `base`. Returns the settings changed.
fn take_over(
    settings: &mut PrinterSettings,
    base: &PrinterSettings,
    theirs: &PrinterSettings,
) -> Vec<&'static str> {
    let mut changed = Vec::new();
    for def in rongta_settings::SETTING_DEFS {
        let Some(value) = theirs.get(def.id) else {
            continue;
        };
        if settings.get(def.id) == base.get(def.id)
            && settings.get(def.id) != Some(value)
            && settings.set(def.id, value.clone()).is_ok()
        {
            changed.push(def.id);
        }
    }
    changed
}

/// Read a profile file. `None` when it does not exist; a file that cannot
/// be read gives the defaults and a warning, and values that no longer
/// validate are skipped with a warning each (see
/// [`PrinterSettings::from_ini_lenient`]). [`Profile::state`] says which, so
/// an old profile is never silently replaced by the defaults.
pub fn read_profile(path: &Path) -> Option<Profile> {
    let raw = match user_files::read(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => {
            return Some(Profile {
                settings: PrinterSettings::default(),
                path: path.to_path_buf(),
                warnings: vec![format!(
                    "cannot read {}: {e}; using the default settings",
                    path.display()
                )],
                notes: Vec::new(),
                state: ProfileState::Unreadable,
                raw: Vec::new(),
            })
        }
    };
    let decoded = DecodedProfile::new(&raw);
    let warnings = if decoded.state == ProfileState::Empty {
        vec![format!(
            "{} holds no settings; using the default settings",
            path.display()
        )]
    } else {
        decoded
            .problems
            .into_iter()
            .map(|p| format!("{}: {p}", path.display()))
            .collect()
    };
    let notes = decoded
        .notes
        .into_iter()
        .map(|n| format!("{}: {n}", path.display()))
        .collect();
    Some(Profile {
        settings: decoded.settings,
        path: path.to_path_buf(),
        warnings,
        notes,
        state: decoded.state,
        raw,
    })
}

/// The folder in which Wrongta 0.3.0 and earlier kept their profiles
/// (`%APPDATA%\Rongta`), when it still holds some and `settings_dir`, the
/// current folder next to it, holds none. The old folder is never read for
/// settings: Rongta's own programs may use it too.
pub fn old_profile_folder(settings_dir: &Path) -> Option<PathBuf> {
    fn has_profile(dir: &Path) -> bool {
        std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                name == "default.ini"
                    || (name.starts_with(&FILE_PORT_PREFIX.to_ascii_lowercase())
                        && name.ends_with(".ini"))
            })
        })
    }
    let name = settings_dir.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("wrongta") {
        return None;
    }
    // "Wrongta" becomes "Rongta" and "wrongta" becomes "rongta".
    let old = if name.starts_with('W') { "Rongta" } else { "rongta" };
    let old = settings_dir.with_file_name(old);
    (!has_profile(settings_dir) && has_profile(&old)).then_some(old)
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

/// The profile shown for `port` by a page outside the app (the printer
/// property page): its saved profile, else the default profile, else `None`
/// for the built-in defaults. Pass the connected `printer` when it is known,
/// or a profile saved under its v0.2.0 name is not found.
pub fn port_profile_or_default(
    settings_dir: &Path,
    port: &str,
    printer: Option<&UsbPrinter>,
) -> Option<Profile> {
    load_port_profile(settings_dir, port, printer)
        .or_else(|| read_profile(&settings_dir.join("default.ini")))
}

/// The settings of [`port_profile_or_default`] without a known printer,
/// with the warnings of the file that was read.
pub fn port_settings_or_defaults(settings_dir: &Path, port: &str) -> (PrinterSettings, Vec<String>) {
    match port_profile_or_default(settings_dir, port, None) {
        Some(profile) => (profile.settings, profile.warnings),
        None => (PrinterSettings::default(), Vec::new()),
    }
}

/// [`save_port_setting_for`] without a known printer.
pub fn save_port_setting(
    settings_dir: &Path,
    port: &str,
    id: &str,
    text: &str,
) -> Result<PathBuf, String> {
    save_port_setting_for(settings_dir, port, None, id, text)
}

/// Store one setting of `port` in this user's profile, the same file the
/// app saves (`settings_file_name(port)` in `settings_dir`). The rest of
/// the profile is kept: it starts from [`port_profile_or_default`]. Pass the
/// connected `printer` when it is known: without it the values of a profile
/// saved under its v0.2.0 name are not found, and the new file then hides
/// that profile from the app.
///
/// Refused, with nothing written: an invalid port name or value, a secret
/// setting (never stored from outside the app), a setting kept in the
/// Windows queue or an action, and a profile that could not be read whole
/// (rewriting it would drop the values that were not loaded).
/// Returns the path written.
pub fn save_port_setting_for(
    settings_dir: &Path,
    port: &str,
    printer: Option<&UsbPrinter>,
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
    let profile = port_profile_or_default(settings_dir, port, printer);
    if let Some(first) = profile.as_ref().and_then(|p| p.warnings.first()) {
        return Err(not_read_whole(first));
    }
    let loaded = profile.map(|p| p.settings).unwrap_or_default();
    let path = settings_dir.join(settings_file_name(port));
    user_files::update(settings_dir, &path, |old| {
        change_one_setting(old, loaded, id, value)
    })?;
    Ok(path)
}

fn not_read_whole(first: &str) -> String {
    format!(
        "the saved settings could not be read whole ({first}); open the Wrongta app to fix them first"
    )
}

/// The new content of a profile file in which only `id` changes. Starts from
/// `old`, the file as it is at the time of the write, because the app may
/// have saved it since `loaded` was read; `loaded` is for a new file.
fn change_one_setting(
    old: Option<&[u8]>,
    loaded: PrinterSettings,
    id: &str,
    value: SettingValue,
) -> Result<user_files::Replacement, String> {
    let mut settings = match old {
        None => loaded,
        Some(old) => {
            let now = DecodedProfile::new(old);
            if now.state != ProfileState::Complete {
                return Err(not_read_whole("the file has just been changed"));
            }
            now.settings
        }
    };
    settings.set(id, value)?;
    Ok(user_files::Replacement {
        text: settings.to_ini(),
        keep_old: false,
    })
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
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    #[cfg(windows)]
    return settings_dir_from([(var("APPDATA"), "Wrongta")]);
    #[cfg(not(windows))]
    return settings_dir_from([
        (var("XDG_CONFIG_HOME"), "wrongta"),
        (var("HOME"), ".config/wrongta"),
    ]);
}

/// The settings folder below the first usable base folder. An empty or
/// relative base is ignored, as the XDG specification asks: it would put the
/// settings below the folder the program was started in, where the next
/// start does not find them.
fn settings_dir_from<const N: usize>(bases: [(Option<PathBuf>, &str); N]) -> PathBuf {
    bases
        .into_iter()
        .find_map(|(base, name)| Some(base.filter(|b| b.is_absolute())?.join(name)))
        .unwrap_or_else(|| PathBuf::from("wrongta"))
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
    /// Successful writes before the next one fails.
    writes_until_failure: Option<usize>,
    /// A print job starts after the connection was opened.
    late_job: bool,
    /// Results of the reads that follow an answer.
    more: std::collections::VecDeque<Result<Vec<u8>, String>>,
    notice: Option<String>,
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
        if dev.fail_write || dev.writes_until_failure.is_some_and(|n| dev.writes > n) {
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
    fn read_more(&mut self, _timeout: Duration) -> Result<Vec<u8>, String> {
        let next = self.device.borrow_mut().more.pop_front();
        next.unwrap_or_else(|| Ok(Vec::new()))
    }
    fn set_timeout(&mut self, timeout: Duration) {
        self.device.borrow_mut().timeouts.push(timeout);
    }
    fn drain_input(&mut self) -> Result<usize, String> {
        let mut dev = self.device.borrow_mut();
        dev.drains += 1;
        Ok(std::mem::take(&mut dev.pending))
    }
    fn check_idle(&mut self) -> Result<(), String> {
        if self.device.borrow().late_job {
            return Err("The print queue is busy.".into());
        }
        Ok(())
    }
    fn notice(&self) -> Option<String> {
        self.device.borrow().notice.clone()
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
        assert!(!app.has_unsaved_changes());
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
        // folder is never read, see old_profile_folder.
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
    fn the_settings_folder_ignores_relative_variables() {
        let base = std::env::temp_dir();
        assert!(base.is_absolute());
        let dir = |first: Option<&str>, second: Option<&Path>| {
            settings_dir_from([
                (first.map(PathBuf::from), "a"),
                (second.map(PathBuf::from), "b"),
            ])
        };
        assert_eq!(dir(base.to_str(), None), base.join("a"));
        for ignored in [None, Some(""), Some("relative")] {
            assert_eq!(dir(ignored, Some(&base)), base.join("b"));
            assert!(dir(ignored, None).is_relative());
        }
    }

    const PORT_A1: &str = "RongtaUSB PORT:SN-A1";

    /// An app with printer A1 selected whose profile file held `content`.
    fn app_with_profile(tag: &str, content: &[u8]) -> (App, MockBackend, PathBuf) {
        let dir = temp_dir(tag);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(settings_file_name(PORT_A1));
        std::fs::write(&file, content).unwrap();
        let mut app = App::new(dir);
        let mut backend = MockBackend::new(vec![printer("A1")]);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, Some(0));
        (app, backend, file)
    }

    fn text_of(id: &str, settings: &PrinterSettings) -> String {
        settings.get_str(id).to_string()
    }

    /// A profile as the app writes it, with values worth keeping.
    fn precious_profile() -> String {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", "shop").unwrap();
        settings.set_text("wifi_key", "secret-key").unwrap();
        settings.set_text("network_ip", "10.1.2.3").unwrap();
        settings.set("density", SettingValue::Number(3)).unwrap();
        settings.to_ini()
    }

    fn utf16le(text: &str) -> Vec<u8> {
        let units = std::iter::once(0xFEFF).chain(text.encode_utf16());
        units.flat_map(u16::to_le_bytes).collect()
    }

    /// The files next to the profiles that saves could leave behind. The
    /// lock file is there on purpose.
    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != user_files::LOCK_FILE)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_ordinary_save_keeps_no_copy() {
        let (mut app, _, file) = app_with_profile("plain", precious_profile().as_bytes());
        assert!(app.profile_problem().is_none());
        assert_eq!(app.settings_source(), Some(file.as_path()));
        for density in [4, 5] {
            app.set_setting("density", SettingValue::Number(density)).unwrap();
            let saved = app.save_profile().unwrap();
            assert_eq!(saved, SavedProfile { path: file.clone(), copy: None, taken_over: vec![] });
        }
        app.reset_settings();
        assert_eq!(app.save_profile().unwrap().copy, None);
        assert_eq!(names(&app.settings_dir), [settings_file_name(PORT_A1)]);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn a_damaged_line_costs_one_value_and_the_file_is_copied() {
        let good = precious_profile();
        // Saved as ANSI: the accented letter is one byte that is not UTF-8.
        let ansi: Vec<u8> = good
            .replace("wifi_ssid=shop", "wifi_ssid=K\u{fc}che")
            .chars()
            .map(|c| u32::from(c) as u8)
            .collect();
        let line = 1 + good.lines().position(|l| l.starts_with("wifi_ssid=")).unwrap();
        let (mut app, _, file) = app_with_profile("ansi", &ansi);
        assert_eq!(text_of("network_ip", &app.settings), "10.1.2.3");
        assert_eq!(text_of("wifi_key", &app.settings), "secret-key");
        assert_eq!(app.settings.get_u32("density"), 3);
        assert_eq!(text_of("wifi_ssid", &app.settings), "");
        let problem = app.profile_problem().unwrap();
        assert_eq!(problem.state, ProfileState::Partial);
        assert_eq!(problem.path, file);
        assert!(problem.problem().unwrap().contains("keeps a copy"));
        assert_eq!(app.load_warnings.len(), 1);
        let place = format!("line {line}: wifi_ssid");
        assert!(app.load_warnings[0].contains(&place), "{:?}", app.load_warnings);

        app.set_setting("density", SettingValue::Number(7)).unwrap();
        let saved = app.save_profile().unwrap();
        let copy = saved.copy.unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), ansi);
        assert!(app.log.iter().any(|e| e.message.contains(&copy.display().to_string())));
        assert!(app.profile_problem().is_none());
        let now = read_profile(&file).unwrap();
        assert_eq!(now.state, ProfileState::Complete);
        assert_eq!(text_of("network_ip", &now.settings), "10.1.2.3");
        assert_eq!(now.settings.get_u32("density"), 7);
        // The next save has nothing left to rescue.
        app.set_setting("density", SettingValue::Number(8)).unwrap();
        assert_eq!(app.save_profile().unwrap().copy, None);
        assert_eq!(names(&app.settings_dir).len(), 2);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn utf16_and_byte_order_marks_are_read() {
        let good = precious_profile();
        let mut with_mark = b"\xEF\xBB\xBF".to_vec();
        with_mark.extend_from_slice(good.as_bytes());
        let little = utf16le(&good);
        let big: Vec<u8> = little.as_chunks::<2>().0.iter().flat_map(|[a, b]| [*b, *a]).collect();
        let want = PrinterSettings::from_ini(&good).unwrap();
        for raw in [with_mark, little.clone(), big] {
            let decoded = DecodedProfile::new(&raw);
            assert_eq!(decoded.state, ProfileState::Complete, "{:?}", decoded.problems);
            assert_eq!(decoded.settings, want);
        }
        // Cut in the middle of a character: the last line is not trusted.
        let cut = utf16le("; x\n[communication]\nwifi_ssid=shop\nnetwork_ip=10.1.2.3");
        let decoded = DecodedProfile::new(&cut[..cut.len() - 1]);
        assert_eq!(decoded.state, ProfileState::Partial);
        assert_eq!(text_of("wifi_ssid", &decoded.settings), "shop");
        let cut = utf16le("[communication]\nwifi_ssid=shop");
        let decoded = DecodedProfile::new(&cut[..cut.len() - 1]);
        assert_eq!(decoded.state, ProfileState::Partial);
        assert_eq!(text_of("wifi_ssid", &decoded.settings), "");
    }

    #[test]
    fn a_save_that_was_cut_off_is_recognized() {
        let whole = precious_profile();
        assert!(whole.ends_with("\n\n"), "cut_off_line relies on this end");
        let first_value = whole.find('=').unwrap();
        let mut unnoticed = Vec::new();
        for end in first_value + 1..whole.len() {
            let decoded = DecodedProfile::new(&whole.as_bytes()[..end]);
            // Only the last line breaks are missing.
            let all_there = whole[end..].trim().is_empty();
            if decoded.state == ProfileState::Complete && !all_there {
                unnoticed.push(&whole[..end]);
            }
            // The value at the cut is never taken for the whole one.
            for id in ["wifi_ssid", "wifi_key", "network_ip"] {
                let value = text_of(id, &decoded.settings);
                let default = text_of(id, &PrinterSettings::default());
                let saved = text_of(id, &PrinterSettings::from_ini(&whole).unwrap());
                assert!(all_there || value == default || value == saved, "{id}={value}");
            }
        }
        // A cut exactly between two sections looks like a finished file.
        assert!(unnoticed.iter().all(|t| t.ends_with("\n\n")), "{unnoticed:?}");
        // Files that people wrote or shortened are not cut off.
        let marker = rongta_settings::ini::FORMAT_MARKER;
        for text in [
            "[base]\ndensity=3".to_string(),
            format!("{marker}\n[base]\ndensity=3\n\n"),
            format!("{marker}\r\n[base]\r\ndensity=3\r\n\r\n"),
            whole.trim_end().to_string(),
        ] {
            let decoded = DecodedProfile::new(text.as_bytes());
            assert_eq!(decoded.state, ProfileState::Complete, "{text}: {:?}", decoded.problems);
            assert_eq!(decoded.settings.get_u32("density"), 3);
        }

        let half = &whole.as_bytes()[..whole.len() / 2];
        let (mut app, _, _) = app_with_profile("cut-off", half);
        assert!(app.load_warnings[0].contains("the file ends here"), "{:?}", app.load_warnings);
        let copy = app.save_profile().unwrap().copy.unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), half);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn skipped_queue_keys_are_notes_and_not_problems() {
        // Profiles of 0.3.0 and earlier carry settings the queue keeps now.
        let old = "[base]\ndensity=3\nfeed_lines=4\ncut_mode=0\n";
        let decoded = DecodedProfile::new(old.as_bytes());
        assert_eq!(decoded.notes.len(), 2, "{:?}", decoded.notes);
        assert!(decoded.problems.is_empty(), "{:?}", decoded.problems);
        assert_eq!(decoded.state, ProfileState::Complete);
        let mixed = format!("{old}no_such_setting=1\nserial_baud=none\n");
        let decoded = DecodedProfile::new(mixed.as_bytes());
        assert_eq!((decoded.notes.len(), decoded.problems.len()), (2, 2));
        assert_eq!(decoded.state, ProfileState::Partial);

        let (mut app, _, file) = app_with_profile("notes", old.as_bytes());
        assert!(app.load_warnings.is_empty());
        assert_eq!(app.log.iter().filter(|e| e.message.contains("feed_lines")).count(), 1);
        // The property page may edit such a profile too.
        save_port_setting(&app.settings_dir, PORT_A1, "serial_baud", "9600").unwrap();
        let now = read_profile(&file).unwrap();
        assert_eq!(now.settings.get_u32("density"), 3);
        assert!(now.notes.is_empty());
        app.reload_settings().unwrap();
        assert_eq!(app.settings, now.settings);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn only_a_line_with_a_value_is_said_to_have_one() {
        let bad = "nothing\n".repeat(150);
        let text = format!("; rongta-settings format 9\n[nowhere]\n[base\ndensity=99\n{bad}");
        let decoded = DecodedProfile::new(text.as_bytes());
        let has_suffix = |p: &String| p.ends_with("; that value was not loaded");
        let [newer, unknown, open, value, .., rest] = &decoded.problems[..] else {
            panic!("{:?}", decoded.problems);
        };
        assert!(newer.contains("newer Wrongta version") && !has_suffix(newer), "{newer}");
        assert!(unknown.contains("[nowhere]") && !has_suffix(unknown), "{unknown}");
        assert!(open.starts_with("line 3: ") && !has_suffix(open), "{open}");
        assert!(value.contains("density") && has_suffix(value), "{value}");
        assert_eq!(rest, "and 54 more");

        // A newer format alone: the values are there, but a page must not
        // write the file.
        let newer = "; rongta-settings format 9\n[base]\ndensity=3\n\n";
        let (app, _, _) = app_with_profile("newer-format", newer.as_bytes());
        assert_eq!(app.settings.get_u32("density"), 3);
        let text = app.profile_problem().unwrap().problem().unwrap();
        assert!(!text.contains("line"), "{text}");
        let err = save_port_setting(&app.settings_dir, PORT_A1, "density", "4").unwrap_err();
        assert!(err.contains("newer Wrongta version"), "{err}");
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn an_empty_profile_is_reported_and_replaced() {
        for content in [&b""[..], b"\0\0\0\0", b" \r\n", b"; rongta-settings format 2\n\n[base]\n"] {
            let (mut app, _, _) = app_with_profile("empty", content);
            assert_eq!(app.profile_problem().unwrap().state, ProfileState::Empty);
            assert_eq!(app.load_warnings.len(), 1);
            // The page leaves the repair to the app.
            save_port_setting(&app.settings_dir, PORT_A1, "density", "3").unwrap_err();
            assert_eq!(app.save_profile().unwrap().copy, None);
            assert!(app.profile_problem().is_none());
            let _ = std::fs::remove_dir_all(&app.settings_dir);
        }
    }

    #[test]
    fn a_profile_that_cannot_be_read_is_not_replaced() {
        let (mut app, mut backend, file) = app_with_profile("unreadable", b"");
        // Larger than any profile.
        let large = vec![b'#'; user_files::MAX_FILE_BYTES as usize + 1];
        std::fs::write(&file, &large).unwrap();
        app.reload_settings().unwrap();
        assert_eq!(app.settings, PrinterSettings::default());
        let problem = app.profile_problem().unwrap();
        assert_eq!(problem.state, ProfileState::Unreadable);
        assert!(problem.problem().unwrap().contains("not replaced"));
        app.set_setting("density", SettingValue::Number(3)).unwrap();
        let error = app.save_profile().unwrap_err();
        assert!(error.contains(&file.display().to_string()), "{error}");
        assert!(app.has_unsaved_changes());
        app.reset_settings();
        app.save_profile().unwrap_err();
        assert_eq!(std::fs::metadata(&file).unwrap().len(), large.len() as u64);
        assert_eq!(names(&app.settings_dir), [settings_file_name(PORT_A1)]);

        // It can be read again by the time of the save: the values that were
        // never shown are kept in a copy.
        app.refresh(&mut backend).unwrap();
        std::fs::write(&file, precious_profile()).unwrap();
        let copy = app.save_profile().unwrap().copy.unwrap();
        assert_eq!(std::fs::read_to_string(copy).unwrap(), precious_profile());
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn a_page_save_starts_from_the_file_as_it_is_when_it_is_written() {
        let change = |old: Option<&[u8]>| {
            let loaded = PrinterSettings::default();
            change_one_setting(old, loaded, "density", SettingValue::Number(7))
        };
        // The app saved these values after the page had read the file.
        let new = change(Some(precious_profile().as_bytes())).unwrap();
        let settings = PrinterSettings::from_ini(&new.text).unwrap();
        assert_eq!(text_of("wifi_ssid", &settings), "shop");
        assert_eq!(settings.get_u32("density"), 7);
        assert!(change(None).is_ok());
        // Damaged since.
        for old in [&b""[..], b"[base]\ndensity=x\n"] {
            let error = change(Some(old)).err().unwrap();
            assert!(error.contains("just been changed"), "{error}");
        }
    }

    #[test]
    fn a_profile_that_appeared_since_loading_is_merged() {
        for default in [Some(precious_profile()), None] {
            let (mut app, _) = app_with_one("appeared");
            if let Some(default) = &default {
                std::fs::create_dir_all(&app.settings_dir).unwrap();
                std::fs::write(app.default_profile_path(), default).unwrap();
            }
            app.reload_settings().unwrap();
            // Saved on the property page, starting from the same values.
            let save = |ip| save_port_setting(&app.settings_dir, PORT_A1, "network_ip", ip).unwrap();
            let file = save("10.9.9.9");
            app.set_setting("density", SettingValue::Number(9)).unwrap();
            let saved = app.save_profile().unwrap();
            assert_eq!((saved.copy, &saved.taken_over[..]), (None, &["network_ip"][..]));
            let now = read_profile(&file).unwrap().settings;
            assert_eq!(now, app.settings);
            assert_eq!(text_of("network_ip", &now), "10.9.9.9");
            assert_eq!(now.get_u32("density"), 9);
            assert_eq!(text_of("wifi_ssid", &now), if default.is_some() { "shop" } else { "" });

            // Settings chosen as a whole are not mixed with the file.
            std::fs::remove_file(&file).unwrap();
            app.reload_settings().unwrap();
            let other = app.settings_dir.join("other.ini");
            std::fs::write(&other, "[base]\ndensity=2\n").unwrap();
            app.use_profile(read_profile(&other).unwrap());
            save_port_setting(&app.settings_dir, PORT_A1, "network_ip", "10.8.8.8").unwrap();
            let page = std::fs::read(&file).unwrap();
            let saved = app.save_profile().unwrap();
            assert!(saved.taken_over.is_empty());
            assert_eq!(std::fs::read(saved.copy.unwrap()).unwrap(), page);
            assert_eq!(app.settings.get_u32("density"), 2);
            let _ = std::fs::remove_dir_all(&app.settings_dir);
        }
    }

    #[test]
    fn programs_that_save_at_the_same_moment_lose_nothing() {
        let changes = [
            ("density", SettingValue::Number(3)),
            ("network_ip", SettingValue::Text("10.1.2.3".into())),
            ("wifi_ssid", SettingValue::Text("shop".into())),
            ("network_mask", SettingValue::Text("255.0.0.0".into())),
        ];
        for exists in [false, true] {
            let dir = temp_dir("together");
            let file = dir.join(settings_file_name(PORT_A1));
            if exists {
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(&file, PrinterSettings::default().to_ini()).unwrap();
            }
            // Every program has loaded the settings before the first saves.
            let all_loaded = std::sync::Barrier::new(changes.len());
            std::thread::scope(|scope| {
                for (id, value) in &changes {
                    let (dir, all_loaded) = (&dir, &all_loaded);
                    scope.spawn(move || {
                        let mut app = App::new(dir);
                        app.refresh(&mut MockBackend::new(vec![printer("A1")])).unwrap();
                        app.set_setting(id, value.clone()).unwrap();
                        all_loaded.wait();
                        app.save_profile().unwrap();
                    });
                }
            });
            let saved = read_profile(&file).unwrap().settings;
            for (id, value) in &changes {
                assert_eq!(saved.get(id), Some(value), "{id}, file existed: {exists}");
            }
            assert_eq!(names(&dir), [settings_file_name(PORT_A1)]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_save_does_not_hide_a_profile_that_was_not_read() {
        // The settings of a printer without its own profile come from the
        // default profile, or from a file with the name v0.2.0 used.
        for source in ["default.ini", "RongtaUSB_PORT_ID-5_2a5d1e1_0_2.ini"] {
            let dir = temp_dir("hidden");
            std::fs::create_dir_all(dir.join(source)).unwrap();
            let p = printer_at(Some("NEW1"), "5&2a5d1e1&0&2");
            let own = dir.join(settings_file_name(&p.port_name));
            let mut app = App::new(&dir);
            app.refresh(&mut MockBackend::new(vec![p])).unwrap();
            assert_eq!(app.profile_problem().unwrap().state, ProfileState::Unreadable);
            app.set_setting("density", SettingValue::Number(3)).unwrap();
            let error = app.save_profile().unwrap_err();
            assert!(error.contains(source), "{error}");
            assert!(app.has_unsaved_changes() && !own.exists());
            // Settings chosen as a whole hide nothing by accident.
            app.reset_settings();
            app.save_profile().unwrap();
            assert!(own.exists());
            // The file can be read again: its values are the base.
            std::fs::remove_file(&own).unwrap();
            std::fs::remove_dir(dir.join(source)).unwrap();
            std::fs::write(dir.join(source), precious_profile()).unwrap();
            app.reload_settings().unwrap();
            app.set_setting("density", SettingValue::Number(9)).unwrap();
            app.save_profile().unwrap();
            assert_eq!(text_of("wifi_ssid", &read_profile(&own).unwrap().settings), "shop");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_change_by_another_program_is_not_undone() {
        let (mut app, _, file) = app_with_profile("merge", precious_profile().as_bytes());
        app.set_setting("density", SettingValue::Number(9)).unwrap();
        app.set_setting("network_mask", SettingValue::Text("255.0.0.0".into())).unwrap();
        // Meanwhile on the property page, one setting changed in both.
        save_port_setting(&app.settings_dir, PORT_A1, "network_ip", "10.9.9.9").unwrap();
        save_port_setting(&app.settings_dir, PORT_A1, "density", "1").unwrap();
        let saved = app.save_profile().unwrap();
        assert_eq!(saved.taken_over, ["network_ip"]);
        assert_eq!(saved.copy, None);
        for settings in [&app.settings, &read_profile(&file).unwrap().settings] {
            assert_eq!(text_of("network_ip", settings), "10.9.9.9");
            assert_eq!(text_of("network_mask", settings), "255.0.0.0");
            assert_eq!(text_of("wifi_ssid", settings), "shop");
            assert_eq!(settings.get_u32("density"), 9);
        }
        // A reset replaces everything on purpose, so the change goes into
        // the copy instead.
        save_port_setting(&app.settings_dir, PORT_A1, "network_ip", "10.8.8.8").unwrap();
        app.reset_settings();
        let saved = app.save_profile().unwrap();
        assert!(saved.taken_over.is_empty());
        let copy = read_profile(&saved.copy.unwrap()).unwrap();
        assert_eq!(text_of("network_ip", &copy.settings), "10.8.8.8");
        assert_eq!(read_profile(&file).unwrap().settings, PrinterSettings::default());
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn the_default_profile_is_copied_when_it_was_not_the_one_loaded() {
        let (mut app, _, _) = app_with_profile("default-copy", precious_profile().as_bytes());
        let default = app.default_profile_path();
        std::fs::write(&default, "[base]\ndensity=1\n").unwrap();
        app.set_setting("density", SettingValue::Number(9)).unwrap();
        let copy = app.save_default_profile().unwrap().copy.unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), b"[base]\ndensity=1\n");
        // The printer's own profile is still unsaved.
        assert!(app.has_unsaved_changes());
        // The same settings again: nothing would be lost.
        assert_eq!(app.save_default_profile().unwrap().copy, None);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn a_failed_enumeration_loads_the_default_profile() {
        struct Broken;
        impl Backend for Broken {
            fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
                Err("cannot enumerate printers".into())
            }
            fn open(&mut self, _: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
                unreachable!()
            }
        }
        let (mut app, _, _) = app_with_profile("enumeration", b"[base]\ndensity=4\n");
        std::fs::write(app.default_profile_path(), precious_profile()).unwrap();
        // The selected printer and its edits stay.
        app.set_setting("density", SettingValue::Number(9)).unwrap();
        app.refresh(&mut Broken).unwrap_err();
        assert_eq!(app.selected, Some(0));
        assert_eq!(app.settings.get_u32("density"), 9);

        let mut app = App::new(&app.settings_dir);
        app.refresh(&mut Broken).unwrap_err();
        assert_eq!(text_of("wifi_ssid", &app.settings), "shop");
        app.set_setting("density", SettingValue::Number(5)).unwrap();
        app.save_default_settings().unwrap();
        let saved = app.load_default_profile().unwrap().settings;
        assert_eq!(text_of("network_ip", &saved), "10.1.2.3");
        assert_eq!(saved.get_u32("density"), 5);
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn a_page_save_starts_from_a_v0_2_0_profile_of_the_printer() {
        let dir = temp_dir("page-legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let p = printer_at(Some("NEW1"), "5&2a5d1e1&0&2");
        std::fs::write(dir.join("RongtaUSB_PORT_ID-5_2a5d1e1_0_2.ini"), precious_profile()).unwrap();
        let shown = port_profile_or_default(&dir, &p.port_name, Some(&p)).unwrap();
        assert_eq!(text_of("wifi_ssid", &shown.settings), "shop");
        save_port_setting_for(&dir, &p.port_name, Some(&p), "density", "7").unwrap();
        let mut app = App::new(&dir);
        app.refresh(&mut MockBackend::new(vec![p])).unwrap();
        assert_eq!(app.settings.get_u32("density"), 7);
        assert_eq!(text_of("wifi_ssid", &app.settings), "shop");
        assert_eq!(text_of("network_ip", &app.settings), "10.1.2.3");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn profiles_of_0_3_0_are_mentioned_but_not_read() {
        let root = temp_dir("old-folder");
        let (old, new) = (root.join("Rongta"), root.join("Wrongta"));
        std::fs::create_dir_all(&old).unwrap();
        let app = App::new(&new);
        // Rongta's own programs can have files there.
        std::fs::write(old.join("PrinterTool.ini"), "x").unwrap();
        assert_eq!(app.old_profiles_notice(), None);
        std::fs::write(old.join("RongtaUSB_PORT_SN-A1.ini"), precious_profile()).unwrap();
        let notice = app.old_profiles_notice().unwrap();
        assert!(notice.contains(&old.display().to_string()), "{notice}");
        assert!(notice.contains(&new.display().to_string()), "{notice}");
        assert!(app.load_profile(PORT_A1).is_none());
        // Settings saved in the new folder end the notice.
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("default.ini"), "").unwrap();
        assert_eq!(app.old_profiles_notice(), None);
        // A folder with another name has no old one next to it.
        assert_eq!(old_profile_folder(&root.join("Other")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_returning_printer_gets_its_unsaved_edits_back() {
        for others in [vec![], vec![printer("B2")]] {
            let (mut app, mut backend) = app_with_one("returns");
            app.set_setting("density", SettingValue::Number(7)).unwrap();
            // Gone, with another printer (or none) in the list.
            backend.printers = others.clone();
            app.refresh(&mut backend).unwrap();
            app.refresh(&mut backend).unwrap();
            assert_eq!(app.selected, None);
            assert!(app.has_unsaved_changes());
            assert!(app.save_settings().is_err());
            // Back again.
            backend.printers.push(printer("A1"));
            app.refresh(&mut backend).unwrap();
            assert_eq!(app.selected_printer().unwrap().port_name, PORT_A1);
            assert_eq!(app.settings.get_u32("density"), 7);
            app.save_settings().unwrap();
            assert_eq!(app.load_settings_for(PORT_A1).unwrap().get_u32("density"), 7);
            let _ = std::fs::remove_dir_all(&app.settings_dir);
        }
        // Edits that were dropped by selecting another printer stay dropped.
        let (mut app, mut backend) = app_with_one("dropped");
        app.set_setting("density", SettingValue::Number(7)).unwrap();
        backend.printers = vec![printer("B2")];
        app.refresh(&mut backend).unwrap();
        app.select(0);
        backend.printers = vec![printer("A1"), printer("B2")];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected_printer().unwrap().port_name, "RongtaUSB PORT:SN-B2");
        assert!(!app.has_unsaved_changes());
    }

    /// Twins as `rongta_usb::enumerate` lists them: named after their USB
    /// connection because the serial number does not tell them apart.
    fn twin(instance: &str) -> UsbPrinter {
        let mut printer = printer_at(Some("A1"), instance);
        printer.id = printer.instance_id();
        printer.port_name = printer.id.port_name();
        printer.serial_conflict = true;
        printer
    }

    #[test]
    fn a_second_printer_with_the_same_serial_does_not_take_the_selection() {
        let first = || printer_at(Some("A1"), "5&1&0&1");
        for edited in [false, true] {
            let dir = temp_dir("twin");
            let mut app = App::new(&dir);
            let mut backend = MockBackend::new(vec![first()]);
            app.refresh(&mut backend).unwrap();
            app.set_setting("density", SettingValue::Number(3)).unwrap();
            app.save_settings().unwrap();
            if edited {
                app.set_setting("density", SettingValue::Number(9)).unwrap();
            }
            // The twin is listed first.
            backend.printers = vec![twin("5&1&0&2"), twin("5&1&0&1")];
            app.log.clear();
            app.refresh(&mut backend).unwrap();
            let now = app.selected_printer().unwrap().clone();
            assert_eq!(now.instance, "5&1&0&1");
            assert!(app.log.iter().any(|e| e.message.contains("is now identified as")));
            assert!(!app.log.iter().any(|e| e.message.contains("no longer connected")));
            assert_eq!(app.has_unsaved_changes(), edited);
            if edited {
                assert_eq!(app.settings.get_u32("density"), 9);
                app.save_settings().unwrap();
                assert_eq!(app.load_settings_for(&now.port_name).unwrap().get_u32("density"), 9);
                assert!(app.other_identity_profile().is_none());
            } else {
                // The other name's profile can be the twin's: only offered.
                assert_eq!(app.settings, PrinterSettings::default());
                let other = app.other_identity_profile().unwrap();
                assert_eq!(other.path, dir.join("RongtaUSB_PORT_SN-A1.ini"));
                assert!(app.log.iter().any(|e| e.message.contains("They were not loaded")));
                // A file without any values is not offered.
                let text = std::fs::read(&other.path).unwrap();
                std::fs::write(&other.path, "").unwrap();
                assert!(app.other_identity_profile().is_none());
                std::fs::write(&other.path, text).unwrap();
                app.use_profile(other);
                assert!(app.has_unsaved_changes());
                assert_eq!(app.settings.get_u32("density"), 3);
                app.save_settings().unwrap();
                assert!(app.other_identity_profile().is_none());
            }
            // The profile under the serial number is still there, and is used
            // again once the twin is gone.
            backend.printers = vec![first()];
            app.refresh(&mut backend).unwrap();
            assert_eq!(app.selected_printer().unwrap().port_name, PORT_A1);
            assert_eq!(app.settings.get_u32("density"), 3);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A printer named after a USB instance that another model has as well.
    #[test]
    fn a_name_that_passes_to_another_model_does_not_take_the_selection() {
        const PLAIN: &str = "RongtaUSB PORT:ID-5&1&0&1";
        let at = |vid: u16, serial: Option<&str>| {
            let mut p = printer_at(serial, "5&1&0&1");
            p.vid = vid;
            p.path = p.path.replace("vid_0dd4", &format!("vid_{vid:04x}"));
            p
        };
        let list = |mut printers: Vec<UsbPrinter>| {
            rongta_usb::resolve_identities(&mut printers);
            printers
        };
        // Neither has a serial number, so both get longer names.
        let dir = temp_dir("shared-instance");
        let mut app = App::new(&dir);
        let mut backend = MockBackend::new(list(vec![at(0x0DD4, None)]));
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected_printer().unwrap().port_name, PLAIN);
        app.set_setting("density", SettingValue::Number(3)).unwrap();
        app.save_settings().unwrap();
        backend.printers = list(vec![at(0x0FE6, None), at(0x0DD4, None)]);
        app.refresh(&mut backend).unwrap();
        let now = app.selected_printer().unwrap();
        assert_eq!(now.vid, 0x0DD4);
        assert_ne!(now.port_name, PLAIN);
        // The profile can also be the other model's, so it is only offered.
        assert_eq!(app.settings, PrinterSettings::default());
        assert_eq!(app.other_identity_profile().unwrap().path, app.settings_path(PLAIN));

        // A printer there that says nothing about itself can be another one.
        let mut silent = at(0x0DD4, None);
        silent.id_query_failed = true;
        backend.printers = vec![silent.clone()];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, None);

        // The selected printer did not answer at first. Once it does, only
        // the other model still needs the plain name.
        let mut app = App::new(&dir);
        let mut backend = MockBackend::new(list(vec![silent]));
        app.refresh(&mut backend).unwrap();
        app.set_setting("density", SettingValue::Number(9)).unwrap();
        backend.printers = list(vec![at(0x0FE6, None), at(0x0DD4, Some("A1"))]);
        assert_eq!(backend.printers[0].port_name, PLAIN);
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected_printer().unwrap().port_name, PORT_A1);
        assert_eq!(app.settings.get_u32("density"), 9);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_or_unknown_printer_at_the_same_connection_is_not_selected() {
        let (mut app, mut backend) = app_with_one("same-connection");
        app.set_setting("density", SettingValue::Number(7)).unwrap();
        let mut silent = printer_at(None, "A1");
        silent.id_query_failed = true;
        backend.printers = vec![silent];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, None);
        assert!(app.has_unsaved_changes());
        let said = |app: &App, text: &str| app.log.iter().any(|e| e.message.contains(text));
        assert!(said(&app, "did not answer its ID request"));
        assert!(!said(&app, "no longer connected"));
        // It answers again.
        backend.printers = vec![printer("A1")];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.settings.get_u32("density"), 7);
        backend.printers = vec![printer_at(Some("B2"), "A1")];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, None);
        assert!(said(&app, "no longer connected"));
    }

    #[test]
    fn a_connection_notice_is_logged_once_per_operation() {
        let (mut app, mut backend) = app_with_one("notice");
        let count = |app: &App| {
            let notices = app.log.iter().filter(|e| e.message.contains("switch the printer off"));
            notices.count()
        };
        app.initialize(&mut backend).unwrap();
        assert_eq!(count(&app), 0);
        backend.device.borrow_mut().notice = Some(abandoned_notice(PORT_A1));
        app.initialize(&mut backend).unwrap();
        assert_eq!(count(&app), 1);
        for _ in 0..6 {
            backend.answer(&[HEALTHY]);
        }
        app.query_status(&mut backend).unwrap();
        assert_eq!(count(&app), 2);
        clear_without_pauses(&mut app, &mut backend).unwrap();
        assert_eq!(count(&app), 3);
    }

    #[test]
    fn a_default_profile_does_not_save_the_edits_of_a_disconnected_printer() {
        let (mut app, mut backend) = app_with_one("default-disconnected");
        app.set_setting("density", SettingValue::Number(7)).unwrap();
        backend.printers.clear();
        app.refresh(&mut backend).unwrap();
        app.save_default_settings().unwrap();
        assert!(app.has_unsaved_changes());
        backend.printers = vec![printer("A1")];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.settings.get_u32("density"), 7);
        assert!(app.has_unsaved_changes());
        let _ = std::fs::remove_dir_all(&app.settings_dir);
    }

    #[test]
    fn a_reconnected_printer_has_no_old_status() {
        let (mut app, mut backend) = app_with_one("reconnected");
        let query = |app: &mut App, backend: &mut MockBackend| {
            for _ in 0..4 {
                backend.answer(&[HEALTHY]);
            }
            app.query_status(backend).unwrap();
        };
        query(&mut app, &mut backend);
        app.refresh(&mut backend).unwrap();
        assert!(app.status.is_some() && app.status_raw.is_some());
        // The same serial number at another socket.
        backend.printers = vec![printer_at(Some("A1"), "9&9&0&9")];
        app.refresh(&mut backend).unwrap();
        assert_eq!(app.selected, Some(0));
        assert!(app.status.is_none() && app.status_raw.is_none());
        query(&mut app, &mut backend);
        backend.printers[0].usb_port = Some("USB004".into());
        app.refresh(&mut backend).unwrap();
        assert!(app.status.is_none());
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
    fn query_status_stops_at_a_timeout() {
        let (mut app, mut backend) = app_with_one("status-timeout");
        backend.answer(&[HEALTHY]);
        let err = app.query_status(&mut backend).unwrap_err();
        assert_eq!(err, "status request 2 failed: timed out reading from printer");
        // Nothing else is asked, so a late answer cannot be misfiled.
        assert_eq!(backend.written(), [16, 4, 1, 16, 4, 2]);
        assert_eq!(app.status_raw, Some([Some(HEALTHY), None, None, None]));
        assert_eq!(app.status, None);
        assert!(app.status_at.is_some());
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
        assert_eq!(parse_hex(" 1B40  0A\n").unwrap(), vec![0x1B, 0x40, 0x0A]);
        assert!(parse_hex("1b4").is_err());
        assert!(parse_hex("zz").is_err());
        // Digits are never joined across a separator.
        for text in ["1B 4 1", "1 2 3 4", "0,1,2,3", "1B400 A", "1b 4 0"] {
            assert!(parse_hex(text).is_err(), "{text}");
        }
        assert_eq!(
            parse_hex("1B, 4 1").unwrap_err(),
            "\"4\" at position 5 has an odd number of digits; write every byte with two digits, \
             such as 04"
        );
        let long = parse_hex(&"a".repeat(10_001)).unwrap_err();
        assert!(long.contains("\"aaaaaaaaaaaa...\" at position 1"), "{long}");
    }

    #[test]
    fn hex_text_marks_only_what_it_cuts() {
        assert_eq!(hex_text(&[]), "");
        assert_eq!(format_hex(&[0x1B, 0x40]), "TX 1B 40");
        assert_eq!(hex_text(&[0xAB; 53]), ["AB"; 53].join(" "));
        assert_eq!(hex_text(&[0xAB; 54]), ["AB"; 53].join(" ") + " ...");
    }

    #[test]
    fn a_private_write_logs_no_content() {
        let (mut app, mut backend) = app_with_one("private-write");
        app.log.clear();
        app.write_private(&mut backend, b"WIFI:P:hunter2;").unwrap();
        assert_eq!(app.log.len(), 1);
        assert!(app.log[0].message.contains("15 bytes"), "{:?}", app.log);
        assert!(!app.log[0].message.contains("57 49"), "{:?}", app.log);
        assert!(app.write_private(&mut backend, &[0x1F, 0x77]).is_err());
    }

    #[test]
    fn nothing_to_send_is_an_error() {
        let (mut app, mut backend) = app_with_one("empty-send");
        assert!(app.write(&mut backend, b"").is_err());
        assert_eq!(backend.opened, 0);
    }

    /// Written out from the code of version 0.4.0.
    #[test]
    fn an_ascii_test_page_has_the_bytes_of_version_0_4_0() {
        let (mut app, mut backend) = app_with_one("test-page-ascii");
        app.print_test(&mut backend).unwrap();
        let mut expected = b"\x1B@\x1Ba\x01\x1BE\x01\x1D!\x00RONGTA\n".to_vec();
        expected.extend(b"\x1D!\x00\x1BE\x00Printer test\n========================\n\x1Ba\x00");
        expected.extend(b"1234567890 ABCDEFGHIJ\nESC/POS test page\n\n\n\x1DV\x01");
        assert_eq!(backend.written(), expected);

        app.test_page = TestPage {
            title: "a\tb ~".into(),
            subtitle: String::new(),
            body: "one\r\ntwo\n\nthree".into(),
            bold: false,
            align_center: false,
            width: 2,
            height: 2,
            cut: false,
            feed: 0,
        };
        backend.device.borrow_mut().written.clear();
        app.print_test(&mut backend).unwrap();
        let mut expected = b"\x1B@\x1Ba\x00\x1BE\x00\x1D!\x11a\tb ~\n".to_vec();
        expected.extend(b"\x1D!\x00\x1BE\x00\n========================\n\x1Ba\x00");
        expected.extend(b"one\ntwo\n\nthree\n");
        assert_eq!(backend.written(), expected);
    }

    #[test]
    fn the_test_page_prints_accented_text_through_code_pages() {
        let (mut app, mut backend) = app_with_one("test-page");
        app.test_page = TestPage {
            title: "Caf\u{e9}".into(),
            body: "5 \u{20ac}\nplain".into(),
            ..TestPage::default()
        };
        app.print_test(&mut backend).unwrap();
        let written = backend.written();
        let has = |part: &[u8]| written.windows(part.len()).any(|w| w == part);
        // Leave Chinese mode, select PC437, and the same for the euro sign.
        assert!(has(b"Caf\x1C.\x1Bt\x00\x82\n"), "{written:02X?}");
        assert!(has(b"5 \x1C.\x1Bt\x13\xD5\nplain\n"), "{written:02X?}");
        assert!(written.ends_with(b"\x1DV\x01\x1B@"), "{written:02X?}");

        backend.device.borrow_mut().written.clear();
        for (text, named) in [("\u{6f22}", "U+6F22"), ("\x1F\x77", "U+001F")] {
            app.test_page.body = text.into();
            let err = app.print_test(&mut backend).unwrap_err();
            assert!(err.contains(named), "{err}");
            assert!(app.test_page.encode().windows(2).any(|w| w == b"\x00?"));
        }
        assert!(backend.written().is_empty());
    }

    #[test]
    fn cutter_answers_are_decoded_and_logged() {
        let mut reply = vec![0u8; 14];
        reply[6..10].copy_from_slice(&1234u32.to_be_bytes());
        reply[10..].copy_from_slice(&56.78f32.to_be_bytes());
        assert_eq!(parse_cutter_counter(&reply), Some((1234, 56.78)));
        assert_eq!(parse_cutter_counter(&reply[..13]), None);
        let mut odd = reply.clone();
        for metres in [f32::NAN, f32::INFINITY, -1.0] {
            odd[10..].copy_from_slice(&metres.to_be_bytes());
            assert_eq!(parse_cutter_counter(&odd), None);
        }

        let (mut app, mut backend) = app_with_one("cutter");
        backend.answer(&reply);
        assert_eq!(app.query_cutter_counter(&mut backend).unwrap(), reply);
        let last: Vec<&str> = app.log.iter().rev().take(3).map(|e| &*e.message).collect();
        assert!(last[0].starts_with("Cutter count: 1234 cuts, 56.78 m"), "{last:?}");
        assert_eq!(last[1], hex_text(&reply));
        assert_eq!(last[2], "TX 1F 1B 1F 19 00 02");
        // An empty answer is not a success.
        backend.answer(&[]);
        assert!(app.query_cutter_counter(&mut backend).is_err());
        assert_eq!(app.log.last().unwrap().message, "TX 1F 1B 1F 19 00 02");
    }

    #[test]
    fn raw_queries_collect_the_whole_answer() {
        let (mut app, mut backend) = app_with_one("raw-query");
        let ask = |app: &mut App, backend: &mut MockBackend| {
            app.query_raw(backend, &[0x1D, 0x49, 65], Duration::from_millis(500))
        };
        backend.answer(b"_V1");
        backend.device.borrow_mut().more.extend([Ok(b".0".to_vec()), Ok(vec![0])]);
        assert_eq!(ask(&mut app, &mut backend).unwrap(), b"_V1.0\0");
        assert_eq!(app.log.last().unwrap(), &LogEntry::received("5F 56 31 2E 30 00"));
        assert_eq!(backend.device.borrow().drains, 1);
        // A failure later on keeps what arrived.
        backend.answer(b"_V");
        backend.device.borrow_mut().more.push_back(Err("unplugged".into()));
        assert_eq!(ask(&mut app, &mut backend).unwrap(), b"_V");
        // An endless answer ends.
        backend.answer(&[0; 64]);
        backend.device.borrow_mut().more.extend((0..100).map(|_| Ok(vec![0; 64])));
        assert_eq!(ask(&mut app, &mut backend).unwrap().len(), 4096);
        backend.device.borrow_mut().more.clear();
        assert!(ask(&mut app, &mut backend).unwrap_err().contains("timed out"));
        let opened = backend.opened;
        for refused in [&[][..], &[0x1F, 0x77, 1], &[0x1B, 0x40, 0x1F, 0x77]] {
            assert!(app.query_raw(&mut backend, refused, Duration::ZERO).is_err());
        }
        assert_eq!(backend.opened, opened);
    }

    #[test]
    fn drawer_and_beep_send_what_the_driver_sends() {
        let (mut app, mut backend) = app_with_one("drawer");
        let driver = |id: &str, value| {
            rongta_settings::escpos_command(id, value, &PrinterSettings::default()).unwrap()
        };
        app.open_drawer(&mut backend, 2).unwrap();
        assert_eq!(backend.written(), driver("drawer_kick", 1));
        backend.device.borrow_mut().written.clear();
        app.open_drawer(&mut backend, 5).unwrap();
        assert_eq!(backend.written(), [0x1B, 0x70, 1, 0x19, 0xFF]);
        assert!(app.open_drawer(&mut backend, 0).is_err());
        backend.device.borrow_mut().written.clear();
        app.beep(&mut backend, Beep::Short).unwrap();
        app.beep(&mut backend, Beep::Long).unwrap();
        assert_eq!(backend.written(), [driver("buzzer", 1), driver("buzzer", 2)].concat());
    }

    #[test]
    fn log_entries_carry_their_time() {
        let before = SystemTime::now();
        let entry = LogEntry::sent("x");
        assert!(entry.time >= before && entry.time <= SystemTime::now());
        let later = LogEntry {
            time: before + Duration::from_secs(60),
            ..entry.clone()
        };
        assert_eq!(entry, later);
        assert_ne!(entry, LogEntry::received("x"));
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(86_400 * 3 + 3_600 * 14 + 187);
        assert_eq!(utc_time_text(time), "14:03:07 UTC");
        assert_eq!(filetime_ticks(SystemTime::UNIX_EPOCH), Some(116_444_736_000_000_000));
        let text = entry.time_text();
        assert_eq!(text.split(':').count(), 3, "{text}");
        assert_eq!(text.ends_with(" UTC"), !cfg!(windows), "{text}");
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
    fn a_partly_sent_group_says_so() {
        let (mut app, mut backend) = app_with_one("partial-group");
        let group = rongta_settings::ConfigGroup::ALL
            .into_iter()
            .find(|g| app.settings.group_frames(*g).is_ok_and(|f| f.len() > 1))
            .unwrap();
        let frames = app.settings.group_frames(group).unwrap();
        backend.device.borrow_mut().writes_until_failure = Some(1);
        let err = app.apply_group(&mut backend, group).unwrap_err();
        let start = format!(
            "Frame 2 of {} failed after 1 were sent: The device disconnected. The",
            frames.len()
        );
        assert!(err.starts_with(&start), "{err}");
        assert_eq!(backend.written(), frames[0]);

        backend.device.borrow_mut().writes_until_failure = Some(0);
        let err = app.apply_group(&mut backend, group).unwrap_err();
        assert_eq!(err, "write failed: The device disconnected.");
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
    fn writes_never_hold_1f_77_as_a_command() {
        let (mut app, mut backend) = app_with_one("guard");
        assert!(app.write(&mut backend, &[0x1F, 0x77, 0x00]).is_err());
        assert!(app.write(&mut backend, &[0x1F, 0x77, 0x01]).is_err());
        assert!(app.write(&mut backend, b"\x1B@\x1F\x77\x01").is_err());
        assert!(app.write(&mut backend, b"\x1B@\x1B@\x1F\x77").is_err());
        let err = app.write(&mut backend, b"Hello\n\x1F\x77").unwrap_err();
        assert!(err.contains("at byte 6"), "{err}");
        assert!(backend.written().is_empty());
        // The pair can be image data.
        app.write(&mut backend, b"\x1B@\x1Dv0\0\x02\0\x01\0\x1F\x77")
            .unwrap();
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
    fn a_large_write_gets_more_time_and_stays_one_write() {
        let (mut app, mut backend) = app_with_one("large-write");
        app.timeout = Duration::from_secs(3);
        app.write(&mut backend, &vec![0; 16 * 1024 - 1]).unwrap();
        assert_eq!(backend.device.borrow().timeouts, [Duration::from_secs(3)]);
        backend.device.borrow_mut().timeouts.clear();
        // An image of 8000 rows of 72 bytes.
        app.write(&mut backend, &vec![0; 8000 * 72]).unwrap();
        assert_eq!(
            backend.device.borrow().timeouts,
            [3, 3 + 35].map(Duration::from_secs)
        );
        assert_eq!(backend.device.borrow().writes, 2);

        backend.device.borrow_mut().fail_write = true;
        let err = app.write(&mut backend, &vec![0; 8000 * 72]).unwrap_err();
        assert!(err.starts_with("write failed: The device disconnected. The printer may"), "{err}");
        assert!(err.contains("off and on"), "{err}");
        let err = app.initialize(&mut backend).unwrap_err();
        assert_eq!(err, "write failed: The device disconnected.");
    }

    #[test]
    fn the_queue_is_checked_again_with_the_current_usb_port() {
        let cached = printer_at(Some("A"), "5&1&0&2");
        let on = |usb_port: Option<&str>| UsbPrinter {
            usb_port: usb_port.map(Into::into),
            ..cached.clone()
        };
        // (cached port, enumerated port) and the ports checked in order.
        for (before, after, checked) in [
            (Some("USB001"), Some("USB001"), ["USB001", "USB001"]),
            (Some("USB001"), Some("USB002"), ["USB001", "USB002"]),
            (None, Some("USB002"), ["-", "USB002"]),
            (Some("USB001"), None, ["USB001", "USB001"]),
        ] {
            let steps = std::cell::RefCell::new(Vec::new());
            let port = |p: &UsbPrinter| p.usb_port.clone().unwrap_or_else(|| "-".into());
            let ((), now) = open_in_order(
                &on(before),
                |p| {
                    steps.borrow_mut().push(port(p));
                    Ok(())
                },
                || {
                    steps.borrow_mut().push("open".into());
                    Ok(())
                },
                || {
                    steps.borrow_mut().push("enumerate".into());
                    Ok(vec![on(after)])
                },
            )
            .unwrap();
            assert_eq!(steps.into_inner(), [checked[0], "open", "enumerate", checked[1]]);
            assert_eq!(port(&now), checked[1]);
        }
        // A job that started meanwhile, and another printer at the port.
        let checks = std::cell::Cell::new(0);
        let second_fails = |_: &UsbPrinter| {
            checks.set(checks.get() + 1);
            if checks.get() == 2 { Err("busy".to_string()) } else { Ok(()) }
        };
        let list = || Ok(vec![on(None)]);
        assert_eq!(open_in_order(&cached, second_fails, || Ok(()), list).unwrap_err(), "busy");
        let other = || Ok(vec![printer_at(Some("B"), "5&1&0&2")]);
        assert!(open_in_order(&cached, |_| Ok(()), || Ok(()), other).is_err());
        // A refusal by the first check does not open the device.
        let open = || -> Result<(), String> { panic!("The device was opened.") };
        assert!(open_in_order(&cached, |_| Err("busy".into()), open, list).is_err());
    }

    #[test]
    fn a_job_that_starts_before_the_logo_upload_stops_it() {
        let (mut app, mut backend) = app_with_one("late-job");
        backend.answer(&[HEALTHY]);
        backend.device.borrow_mut().late_job = true;
        let result = app.send_stored_logos(
            &mut backend,
            &nv_logo_clear(),
            0,
            Duration::from_secs(1),
            Duration::ZERO,
        );
        assert!(
            matches!(&result, Err(StoredLogoError::NotSent(m)) if m.contains("queue is busy")),
            "{result:?}"
        );
        // Only the status request was sent.
        assert_eq!(backend.written(), [0x10, 0x04, 1]);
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
