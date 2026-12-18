//! egui user interface.
//!
//! Device and installation operations run on worker threads (see [`Jobs`]),
//! so the window keeps responding while a printer or the spooler is slow.
//! At most one operation runs per device (plus one enumeration and one
//! Windows installation task at a time), and every failure is written to
//! the Activity log as well as shown in a toast.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, RichText};
use rongta_app::{
    default_settings_dir, App, Backend, Connection, LogEntry, LogKind, TestPage, UsbBackend,
};
use rongta_escpos::{BarcodeKind, CutMode, EscPos, QrErrorCorrection, StatusReport};
use rongta_settings::{defs_in, Gpd, Kind, PrinterSettings, Section, SettingDef, SettingValue};
use rongta_usb::{normalize_device_key, Ieee1284Id, UsbPrinter};

use crate::{logo, portsync};

pub fn run(demo: bool) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("Rongta Printer Tool"),
        ..Default::default()
    };
    eframe::run_native(
        "Rongta Printer Tool",
        options,
        Box::new(move |cc| Ok(Box::new(RongtaGui::new(cc, demo)))),
    )
    .map_err(|e| e.to_string())
}

/// Render every page once without a window; used by `--self-check` and tests.
pub fn self_check(demo: bool) -> Result<(), String> {
    let ctx = egui::Context::default();
    let mut gui = RongtaGui::headless(demo);
    for tab in Tab::ALL {
        gui.tab = tab;
        for section in Section::ALL {
            gui.settings_section = section;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
            output.textures_delta.clear();
        }
    }
    // The dialogs.
    for confirm in [Confirm::SwitchPrinter(String::new()), Confirm::RemoveQueues] {
        gui.confirm = Some(confirm);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
    }
    gui.confirm = None;
    gui.toast("self-check", true);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.toast_area(ui.ctx()));
    output.textures_delta.clear();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Settings,
    Tools,
    Status,
    Windows,
    Log,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::Dashboard,
        Tab::Settings,
        Tab::Tools,
        Tab::Status,
        Tab::Windows,
        Tab::Log,
    ];
    fn label(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Settings => "Settings",
            Tab::Tools => "Tools",
            Tab::Status => "Status",
            Tab::Windows => "Windows printers",
            Tab::Log => "Activity",
        }
    }
}

struct ToolState {
    text: String,
    hex: String,
    barcode_kind: usize,
    barcode_data: String,
    barcode_height: u8,
    barcode_width: u8,
    qr_data: String,
    qr_module: u8,
    qr_ec: usize,
    feed: u8,
    cut_full: bool,
    align: usize,
    bold: bool,
    underline: u8,
    width: u8,
    height: u8,
    inverse: bool,
    logo_path: String,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            text: "Hello from rongta-tool".into(),
            hex: "1B 40 0A".into(),
            barcode_kind: 4,
            barcode_data: "1234567890".into(),
            barcode_height: 60,
            barcode_width: 2,
            qr_data: "https://github.com/0x9-ca/wrongta".into(),
            qr_module: 4,
            qr_ec: 1,
            feed: 3,
            cut_full: false,
            align: 0,
            bold: false,
            underline: 0,
            width: 1,
            height: 1,
            inverse: false,
            logo_path: String::new(),
        }
    }
}

struct Toast {
    message: String,
    ok: bool,
    at: Instant,
}

/// A question the user must answer before the GUI continues.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    /// Switch to the printer with this port name although the settings
    /// have unsaved changes.
    SwitchPrinter(String),
    /// Delete every Rongta print queue.
    RemoveQueues,
}

// ---------------------------------------------------------------------------
// Background jobs
// ---------------------------------------------------------------------------

/// Which backend new jobs use. Each job creates its own backend on its
/// worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Usb,
    Demo,
}

impl BackendKind {
    fn make(self) -> Box<dyn Backend> {
        match self {
            BackendKind::Usb => Box::new(UsbBackend),
            BackendKind::Demo => Box::new(DemoBackend::new()),
        }
    }
}

/// Resource a job uses exclusively. Only one job per key runs at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum JobKey {
    /// USB enumeration (Refresh).
    Enumerate,
    /// One device, by normalized interface path.
    Device(String),
    /// Spooler / installation tasks.
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows,
}

impl JobKey {
    fn device(printer: &UsbPrinter) -> Self {
        JobKey::Device(normalize_device_key(&printer.path))
    }
}

/// One operation on a printer, run by [`run_device_op`].
enum DeviceOp {
    Write(Vec<u8>),
    SendHex(String),
    PrintTest(TestPage),
    Initialize,
    FeedCut { feed: u8, mode: CutMode },
    SelfTest,
    Apply(PrinterSettings),
    QueryStatus,
    Logo { path: String, paper_width_mm: u32 },
}

/// What a device operation produced.
struct DeviceOutcome {
    printer: UsbPrinter,
    result: Result<(), String>,
    log: Vec<LogEntry>,
    status_query: bool,
    status: Option<StatusReport>,
    status_raw: Option<[Option<u8>; 4]>,
    /// The settings sent by a successful `Apply`.
    applied: Option<PrinterSettings>,
}

/// What a Windows installation task produced.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct WindowsOutcome {
    /// New text for the output box.
    output: Option<String>,
    /// Summary for the toast and the log.
    message: String,
    ok: bool,
    /// Do not toast or log a success (background checks).
    quiet: bool,
    /// Fresh port monitor state.
    monitor: Option<Result<bool, String>>,
    /// Port registry values may have changed (queues were created).
    registry_changed: bool,
}

enum JobOutput {
    Enumerated(Result<Vec<UsbPrinter>, String>),
    Device(Box<DeviceOutcome>),
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows(WindowsOutcome),
}

struct JobDone {
    key: JobKey,
    label: String,
    /// `Err` holds the panic message when the job panicked.
    output: Result<JobOutput, String>,
}

/// Runs jobs on worker threads and collects their results.
struct Jobs {
    tx: Sender<JobDone>,
    rx: Receiver<JobDone>,
    running: HashMap<JobKey, String>,
    /// Woken when a job finishes.
    repaint: Option<egui::Context>,
    /// Run jobs inline (headless self-check and tests).
    synchronous: bool,
}

impl Jobs {
    fn new(repaint: Option<egui::Context>, synchronous: bool) -> Self {
        let (tx, rx) = channel();
        Jobs {
            tx,
            rx,
            running: HashMap::new(),
            repaint,
            synchronous,
        }
    }

    fn is_running(&self, key: &JobKey) -> bool {
        self.running.contains_key(key)
    }

    fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    /// Start `work` unless a job with the same key is running.
    fn start(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<(), String> {
        if let Some(running) = self.running.get(&key) {
            return Err(format!("{running} is still running; wait for it to finish"));
        }
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let done_key = key.clone();
        let done_label = label.to_string();
        let task = move || {
            let output = catch_unwind(AssertUnwindSafe(work)).map_err(panic_message);
            // The receiver only goes away when the window is closed.
            let _ = tx.send(JobDone {
                key: done_key,
                label: done_label,
                output,
            });
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        };
        if self.synchronous {
            task();
        } else {
            std::thread::Builder::new()
                .name("rongta-job".into())
                .spawn(task)
                .map_err(|e| format!("cannot start {label}: {e}"))?;
        }
        self.running.insert(key, label.to_string());
        Ok(())
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "internal error".to_string())
}

/// Run one device operation (on a worker thread).
///
/// The operation runs on a private [`App`] that knows only `printer`, so
/// the validation and logging in `rongta-app` are reused while the GUI's
/// own state stays on the UI thread.
fn run_device_op(
    kind: BackendKind,
    printer: UsbPrinter,
    timeout: Duration,
    op: DeviceOp,
) -> DeviceOutcome {
    let mut app = App::new(PathBuf::new());
    app.log.clear();
    app.timeout = timeout;
    app.printers = vec![printer.clone()];
    app.selected = Some(0);
    let mut backend = kind.make();
    let backend = backend.as_mut();
    let mut status_query = false;
    let mut applied = None;
    let result = match op {
        DeviceOp::Write(data) => app.write(backend, &data),
        DeviceOp::SendHex(hex) => app.send_hex(backend, &hex),
        DeviceOp::PrintTest(page) => {
            app.test_page = page;
            app.print_test(backend)
        }
        DeviceOp::Initialize => app.initialize(backend),
        DeviceOp::FeedCut { feed, mode } => app.feed_and_cut(backend, feed, mode),
        DeviceOp::SelfTest => app.self_test(backend),
        DeviceOp::Apply(settings) => {
            app.settings = settings.clone();
            let result = app.apply_settings(backend);
            if result.is_ok() {
                applied = Some(settings);
            }
            result
        }
        DeviceOp::QueryStatus => {
            status_query = true;
            app.query_status(backend).map(|_| ())
        }
        DeviceOp::Logo {
            path,
            paper_width_mm,
        } => {
            logo::escpos_from_file(&path, paper_width_mm).and_then(|data| app.write(backend, &data))
        }
    };
    DeviceOutcome {
        printer,
        result,
        log: app.log,
        status_query,
        status: app.status,
        status_raw: app.status_raw,
        applied,
    }
}

/// Backend that returns a list enumerated earlier (on a worker thread), so
/// [`App::refresh`] can apply it on the UI thread.
struct EnumeratedBackend(Vec<UsbPrinter>);

impl Backend for EnumeratedBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(std::mem::take(&mut self.0))
    }
    fn open(&mut self, _printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        Err("device access is not available here".into())
    }
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

pub struct RongtaGui {
    app: App,
    backend: BackendKind,
    jobs: Jobs,
    tab: Tab,
    settings_section: Section,
    tools: ToolState,
    toast: Option<Toast>,
    confirm: Option<Confirm>,
    demo: bool,
    windows_output: String,
    ini_path: String,
    /// Include secret settings (Wi-Fi key) in INI exports.
    export_secrets: bool,
    /// Text settings being edited whose current text does not validate:
    /// id -> (text, error). The stored setting keeps its last valid value.
    text_edits: HashMap<&'static str, (String, String)>,
    /// Port whose settings are loaded.
    loaded_port: Option<String>,
    /// Port registry values read when the settings of `loaded_port` were
    /// loaded (`None` when the port had no registry entry).
    registry_snapshot: Option<portsync::RegistryValues>,
    /// Last known port monitor state (`None`: not checked yet).
    #[cfg_attr(not(windows), allow(dead_code))]
    monitor_state: Option<Result<bool, String>>,
}

impl RongtaGui {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self::build(demo, Jobs::new(Some(cc.egui_ctx.clone()), false))
    }

    /// GUI state without a window; jobs run synchronously.
    pub fn headless(demo: bool) -> Self {
        let mut gui = Self::build(demo, Jobs::new(None, true));
        gui.poll_jobs();
        gui
    }

    fn build(demo: bool, jobs: Jobs) -> Self {
        let mut gui = RongtaGui {
            app: App::new(default_settings_dir()),
            backend: if demo {
                BackendKind::Demo
            } else {
                BackendKind::Usb
            },
            jobs,
            tab: Tab::Dashboard,
            settings_section: Section::Base,
            tools: ToolState::default(),
            toast: None,
            confirm: None,
            demo,
            windows_output: String::new(),
            ini_path: "rongta-settings.ini".into(),
            export_secrets: false,
            text_edits: HashMap::new(),
            loaded_port: None,
            registry_snapshot: None,
            monitor_state: None,
        };
        gui.refresh();
        gui
    }

    // -- Messages -------------------------------------------------------

    fn toast(&mut self, message: impl Into<String>, ok: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            ok,
            at: Instant::now(),
        });
    }

    /// Show an error and keep it in the Activity log and the error banner.
    fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::error(message.clone()));
        self.app.last_error = Some(message.clone());
        self.toast(message, false);
    }

    fn report_success(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::success(message.clone()));
        self.toast(message, true);
    }

    // -- Jobs -----------------------------------------------------------

    fn refresh(&mut self) {
        let kind = self.backend;
        if let Err(e) = self.jobs.start(JobKey::Enumerate, "Refresh", move || {
            JobOutput::Enumerated(kind.make().printers())
        }) {
            self.toast(e, false);
        }
    }

    /// Start `op` on the selected printer.
    fn start_device_op(&mut self, label: &str, op: DeviceOp) {
        let printer = match self.app.require_printer() {
            Ok(p) => p.clone(),
            Err(e) => {
                self.toast(e, false);
                return;
            }
        };
        let (kind, timeout) = (self.backend, self.app.timeout);
        let result = self.jobs.start(JobKey::device(&printer), label, move || {
            JobOutput::Device(Box::new(run_device_op(kind, printer, timeout, op)))
        });
        if let Err(e) = result {
            self.toast(e, false);
        }
    }

    /// True when an operation on the selected printer is running.
    fn selected_busy(&self) -> bool {
        self.app
            .selected_printer()
            .is_some_and(|p| self.jobs.is_running(&JobKey::device(p)))
    }

    /// True when a device operation can be started now.
    fn device_ready(&self) -> bool {
        self.app.selected_printer().is_some() && !self.selected_busy()
    }

    fn is_selected(&self, printer: &UsbPrinter) -> bool {
        self.app.selected_printer().is_some_and(|p| {
            p.id == printer.id
                && normalize_device_key(&p.path) == normalize_device_key(&printer.path)
        })
    }

    /// Apply the results of finished jobs.
    fn poll_jobs(&mut self) {
        while let Ok(done) = self.jobs.rx.try_recv() {
            self.jobs.running.remove(&done.key);
            match done.output {
                Ok(output) => self.finish_job(&done.label, output),
                Err(panic) => self.report_error(format!("{} failed: {panic}", done.label)),
            }
        }
    }

    fn finish_job(&mut self, label: &str, output: JobOutput) {
        match output {
            JobOutput::Enumerated(Ok(printers)) => {
                let result = self.app.refresh(&mut EnumeratedBackend(printers));
                if let Err(e) = result {
                    self.report_error(format!("{label} failed: {e}"));
                }
                self.selection_changed();
            }
            JobOutput::Enumerated(Err(e)) => self.report_error(format!("{label} failed: {e}")),
            JobOutput::Device(outcome) => self.finish_device_op(label, *outcome),
            JobOutput::Windows(outcome) => self.finish_windows_task(outcome),
        }
    }

    fn finish_device_op(&mut self, label: &str, outcome: DeviceOutcome) {
        self.app.log.extend(outcome.log);
        let current = self.is_selected(&outcome.printer);
        if outcome.status_query && current {
            self.app.status = outcome.status;
            self.app.status_raw = outcome.status_raw;
        }
        match outcome.result {
            Ok(()) => match outcome.applied {
                Some(settings) if current => {
                    let port = outcome.printer.port_name.clone();
                    // Applying does not save the profile, so the snapshot
                    // it was saved against stays as it is.
                    let _ =
                        self.sync_and_report(&port, &settings, "Settings applied to the printer");
                }
                Some(_) => {
                    let message = format!(
                        "Settings applied to {}; the Windows port settings were not updated \
                         because another printer is selected now",
                        outcome.printer.port_name
                    );
                    self.app.log.push(LogEntry::info(message.clone()));
                    self.toast(message, true);
                }
                None => self.toast(format!("{label}: done"), true),
            },
            Err(e) => self.report_error(format!("{label} failed: {e}")),
        }
    }

    fn finish_windows_task(&mut self, outcome: WindowsOutcome) {
        if let Some(output) = outcome.output {
            self.windows_output = output;
        }
        if let Some(state) = outcome.monitor {
            self.monitor_state = Some(state);
        }
        if outcome.registry_changed {
            self.resnapshot_registry();
        }
        if !outcome.ok {
            self.report_error(outcome.message);
        } else if !outcome.quiet {
            self.report_success(outcome.message);
        }
    }

    // -- Selection and settings storage ---------------------------------

    /// Ask before switching away from unsaved edits.
    fn request_select(&mut self, index: usize) {
        if self.app.selected == Some(index) || index >= self.app.printers.len() {
            return;
        }
        if self.app.has_unsaved_changes() {
            self.confirm = Some(Confirm::SwitchPrinter(
                self.app.printers[index].port_name.clone(),
            ));
        } else {
            self.select_printer(index);
        }
    }

    /// Select a printer, discarding unsaved edits.
    fn select_printer(&mut self, index: usize) {
        self.app.select(index);
        self.selection_changed();
    }

    /// Load the port registry settings when a different port is selected.
    fn selection_changed(&mut self) {
        let port = self.app.selected_printer().map(|p| p.port_name.clone());
        if port == self.loaded_port {
            return;
        }
        self.text_edits.clear();
        self.loaded_port = port.clone();
        self.registry_snapshot = None;
        if let Some(port) = port {
            self.overlay_registry(&port);
        }
        self.report_load_warnings();
    }

    /// Lay the port's registry settings (edited on the Windows property
    /// page) over the settings just loaded from the INI file: the values
    /// changed there since this user last saved the port's settings (see
    /// [`rongta_app::registry_overrides`]).
    fn overlay_registry(&mut self, port: &str) {
        if !portsync::port_exists(port) {
            return;
        }
        let values = portsync::read(port);
        if !self.app.has_unsaved_changes() {
            let overrides = self.app.registry_overrides(port, &values);
            let changed = portsync::overlay(&mut self.app.settings, &overrides);
            if !changed.is_empty() {
                self.app.log.push(LogEntry::info(format!(
                    "Loaded {} setting(s) from the Windows printer settings of {port}: {}",
                    changed.len(),
                    changed.join(", ")
                )));
            }
        }
        self.registry_snapshot = Some(values);
    }

    /// Re-read the snapshot without changing the settings (after the
    /// installer wrote port values from our saved settings).
    fn resnapshot_registry(&mut self) {
        if let Some(port) = self.loaded_port.clone() {
            self.registry_snapshot = portsync::port_exists(&port).then(|| portsync::read(&port));
        }
    }

    /// Reload the stored settings of the selected printer.
    fn reload_settings(&mut self) {
        let Ok(port) = self.app.require_printer().map(|p| p.port_name.clone()) else {
            return;
        };
        let (settings, source) = match self.app.load_profile(&port) {
            Some(p) => (self.app.take_profile(p), "saved settings"),
            None => match self.app.load_default_profile() {
                Some(p) => (self.app.take_profile(p), "default profile"),
                None => {
                    self.app.load_warnings.clear();
                    (PrinterSettings::default(), "defaults")
                }
            },
        };
        self.app.settings = settings;
        self.app.dirty = false;
        self.text_edits.clear();
        self.loaded_port = Some(port.clone());
        self.registry_snapshot = None;
        self.overlay_registry(&port);
        if self.app.load_warnings.is_empty() {
            self.toast(format!("Loaded the {source} for {port}"), true);
        } else {
            self.report_load_warnings();
        }
    }

    /// Tell the user that some saved values could not be loaded.
    fn report_load_warnings(&mut self) {
        let n = self.app.load_warnings.len();
        if n > 0 {
            self.toast(
                format!(
                    "{n} saved setting(s) could not be loaded and use their defaults; see \
                     Activity"
                ),
                false,
            );
        }
    }

    /// Save the settings of the selected printer (INI and port registry).
    /// Returns false when nothing was saved.
    fn save_settings(&mut self) -> bool {
        let port = match self.app.require_printer() {
            Ok(p) => p.port_name.clone(),
            Err(e) => {
                self.report_error(e);
                return false;
            }
        };
        let settings = self.app.settings.clone();
        if let Err(e) = self.app.save_settings() {
            self.report_error(format!("Save failed: {e}"));
            return false;
        }
        // What this user's profile was saved against (see
        // `rongta_app::registry_overrides`). This is the snapshot the sync
        // leaves behind, not a fresh read: a value kept because it was
        // changed on the property page must still count as changed, so the
        // next Load shows it and the next Save does not overwrite it.
        if let Some(snapshot) = self.sync_and_report(&port, &settings, "Settings saved") {
            if let Err(e) = self.app.record_registry_snapshot(&port, &snapshot) {
                self.app.log.push(LogEntry::error(e));
            }
        }
        true
    }

    /// Sync and report; returns the registry snapshot after the sync (see
    /// [`portsync::snapshot_after_sync`]), or `None` when the port has no
    /// registry entry.
    fn sync_and_report(
        &mut self,
        port: &str,
        settings: &PrinterSettings,
        done: &str,
    ) -> Option<portsync::RegistryValues> {
        let (result, snapshot) = self.sync_port_settings(port, settings);
        match result {
            Ok(detail) => self.report_success(format!("{done}; {detail}")),
            Err(e) => self.report_error(format!("{done}, but {e}")),
        }
        snapshot
    }

    /// Mirror `settings` into the port monitor's registry key so the
    /// Windows driver and the GUI see the same values.
    ///
    /// Only existing ports are updated (the installer creates them). Values
    /// changed on the Windows property page since they were loaded are not
    /// overwritten. Secrets are never written.
    ///
    /// Also returns the registry snapshot after the sync (`None` when the
    /// port has no registry entry).
    fn sync_port_settings(
        &mut self,
        port: &str,
        settings: &PrinterSettings,
    ) -> (Result<String, String>, Option<portsync::RegistryValues>) {
        if !portsync::port_exists(port) {
            return (Ok("no Windows printer uses this port yet".into()), None);
        }
        let current = portsync::read(port);
        let is_loaded = self.loaded_port.as_deref() == Some(port);
        let snapshot = if is_loaded {
            self.registry_snapshot.as_ref()
        } else {
            None
        };
        let plan = portsync::plan_sync(settings, &current, snapshot);
        let failures = portsync::write(port, &plan.writes);
        // Remember what we wrote; ids in conflict keep their old snapshot
        // value so they stay protected until reloaded.
        let next = portsync::snapshot_after_sync(snapshot.unwrap_or(&current), &plan, &failures);
        if is_loaded {
            self.registry_snapshot = Some(next.clone());
        }
        let mut problems = Vec::new();
        if !failures.is_empty() {
            problems.push(format!(
                "{} of {} Windows printer setting(s) could not be written ({}). Your saved \
                 settings are used by this program, but the printer's property page and other \
                 users keep the stored values; run the Rongta tool as administrator to update \
                 them",
                failures.len(),
                plan.writes.len(),
                failures.join("; ")
            ));
        }
        if !plan.conflicts.is_empty() {
            problems.push(format!(
                "{} setting(s) were changed in the Windows printer properties since they were \
                 loaded and were kept ({}); press Load to see them",
                plan.conflicts.len(),
                plan.conflicts.join(", ")
            ));
        }
        if !plan.invalid.is_empty() {
            problems.push(format!(
                "some values cannot be stored: {}",
                plan.invalid.join("; ")
            ));
        }
        let result = if problems.is_empty() {
            Ok(match plan.writes.len() {
                0 => "the Windows printer settings were already up to date".into(),
                n => format!("{n} Windows printer setting(s) updated"),
            })
        } else {
            Err(problems.join(". "))
        };
        (result, Some(next))
    }

    // -- Drawing --------------------------------------------------------

    fn draw(&mut self, root: &mut egui::Ui) {
        self.poll_jobs();

        egui::Panel::top("top").show(root, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Rongta Printer Tool");
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "{} printer{}",
                        self.app.printers.len(),
                        if self.app.printers.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ))
                    .weak(),
                );
                if self.demo {
                    ui.label(RichText::new("DEMO").color(Color32::YELLOW).strong());
                }
                if !self.jobs.is_idle() {
                    ui.separator();
                    ui.spinner();
                    let mut running: Vec<&str> =
                        self.jobs.running.values().map(String::as_str).collect();
                    running.sort_unstable();
                    ui.label(RichText::new(running.join(", ")).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let enumerating = self.jobs.is_running(&JobKey::Enumerate);
                    if ui
                        .add_enabled(!enumerating, egui::Button::new("Refresh"))
                        .clicked()
                    {
                        self.refresh();
                    }
                    if let Some(p) = self.app.selected_printer() {
                        ui.label(
                            RichText::new(p.model.clone().unwrap_or_else(|| "Printer".into()))
                                .strong(),
                        );
                    }
                });
            });
            ui.horizontal(|ui| {
                for tab in Tab::ALL {
                    ui.selectable_value(&mut self.tab, tab, tab.label());
                }
            });
        });

        egui::Panel::left("printers")
            .resizable(true)
            .default_size(270.0)
            .show(root, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("Printers").strong());
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if self.app.printers.is_empty() {
                            ui.label(RichText::new("No USB printer found").weak());
                        } else if self.app.selected.is_none() {
                            ui.label(RichText::new("Select a printer").weak());
                        }
                        let selected = self.app.selected;
                        let items: Vec<(usize, RichText)> = self
                            .app
                            .printers
                            .iter()
                            .enumerate()
                            .map(|(index, printer)| (index, printer_label(printer)))
                            .collect();
                        let mut clicked = None;
                        for (index, text) in items {
                            if ui.selectable_label(selected == Some(index), text).clicked() {
                                clicked = Some(index);
                            }
                        }
                        if let Some(index) = clicked {
                            self.request_select(index);
                        }
                    });
                ui.separator();
                ui.label(RichText::new("Ports").strong());
                egui::ScrollArea::vertical()
                    .id_salt("ports")
                    .show(ui, |ui| {
                        for p in &self.app.printers {
                            ui.label(RichText::new(&p.port_name).monospace().small());
                        }
                    });
            });

        egui::CentralPanel::default().show(root, |ui| {
            if let Some(error) = self.app.last_error.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::LIGHT_RED, error);
                    if ui.small_button("dismiss").clicked() {
                        self.app.last_error = None;
                    }
                });
                ui.separator();
            }
            match self.tab {
                Tab::Dashboard => self.dashboard(ui),
                Tab::Settings => self.settings_page(ui),
                Tab::Tools => self.tools_page(ui),
                Tab::Status => self.status_page(ui),
                Tab::Windows => self.windows_page(ui),
                Tab::Log => self.log_page(ui),
            }
        });

        let ctx = root.ctx().clone();
        self.confirm_dialog(&ctx);
        self.toast_area(&ctx);
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        // 0 = cancel, 1 = primary, 2 = secondary.
        let mut choice: Option<u8> = None;
        let response = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            match &confirm {
                Confirm::SwitchPrinter(port) => {
                    ui.heading("Unsaved changes");
                    ui.label(format!(
                        "The settings have unsaved changes. Switching to {port} loads its \
                         settings and discards the changes unless you save them first."
                    ));
                }
                Confirm::RemoveQueues => {
                    ui.heading("Remove Rongta printers");
                    ui.label(
                        "Delete every Windows print queue that uses a Rongta driver? Print \
                         jobs waiting in those queues are lost.",
                    );
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| match &confirm {
                Confirm::SwitchPrinter(_) => {
                    if ui.button("Save, then switch").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Discard changes").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
                Confirm::RemoveQueues => {
                    if ui.button("Remove").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
            });
        });
        if choice.is_none() && response.should_close() {
            choice = Some(0);
        }
        let Some(choice) = choice else { return };
        self.confirm = None;
        match (confirm, choice) {
            (Confirm::SwitchPrinter(port), 1 | 2) => {
                if choice == 1 && !self.save_settings() {
                    return;
                }
                match self.app.printers.iter().position(|p| p.port_name == port) {
                    Some(index) => self.select_printer(index),
                    None => self.toast(format!("{port} is no longer connected"), false),
                }
            }
            (Confirm::RemoveQueues, 1) => self.remove_queues(),
            _ => {}
        }
    }

    fn toast_area(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        if toast.at.elapsed() > Duration::from_secs(6) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let color = if toast.ok {
            Color32::LIGHT_GREEN
        } else {
            Color32::LIGHT_RED
        };
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(520.0);
                    ui.colored_label(color, &toast.message);
                });
            });
    }

    // -- Dashboard ------------------------------------------------------

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Dashboard");
            let Some(printer) = self.app.selected_printer() else {
                ui.label(if self.app.printers.is_empty() {
                    "Connect a Rongta USB printer and press Refresh."
                } else {
                    "Select a printer in the list on the left."
                });
                return;
            };
            if printer.serial_conflict {
                ui.colored_label(
                    Color32::YELLOW,
                    "Another connected printer reports the same serial number. This printer \
                     is identified by its USB port; keep it plugged into the same port.",
                );
            }
            ui.add_space(4.0);
            egui::Grid::new("identity")
                .num_columns(2)
                .spacing([24.0, 4.0])
                .show(ui, |ui| {
                    for (label, value) in self.app.identity_lines() {
                        ui.label(RichText::new(label).strong());
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            let ready = self.device_ready();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Test page"))
                    .clicked()
                {
                    let page = self.app.test_page.clone();
                    self.start_device_op("Test page", DeviceOp::PrintTest(page));
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Initialize"))
                    .clicked()
                {
                    self.start_device_op("Initialize", DeviceOp::Initialize);
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Feed + cut"))
                    .clicked()
                {
                    self.start_device_op(
                        "Feed + cut",
                        DeviceOp::FeedCut {
                            feed: 3,
                            mode: CutMode::Partial,
                        },
                    );
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Query status"))
                    .clicked()
                {
                    self.start_device_op("Query status", DeviceOp::QueryStatus);
                    self.tab = Tab::Status;
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Self test"))
                    .clicked()
                {
                    self.start_device_op("Self test", DeviceOp::SelfTest);
                }
                if self.selected_busy() {
                    ui.spinner();
                }
            });
            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("Current settings").strong());
            for section in Section::ALL {
                let values = self.app.settings_by_section(section);
                if values.is_empty() {
                    continue;
                }
                ui.label(RichText::new(section.label()).weak());
                for (id, _label, _value) in values {
                    ui.horizontal(|ui| {
                        ui.label(format!("{id:<24}"));
                        ui.label(self.app.settings.display(id));
                    });
                }
            }
        });
    }

    // -- Settings -------------------------------------------------------

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.horizontal_wrapped(|ui| {
            for section in Section::ALL {
                ui.selectable_value(&mut self.settings_section, section, section.label());
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            let has_printer = self.app.selected_printer().is_some();
            if ui
                .add_enabled(self.device_ready(), egui::Button::new("Apply to printer"))
                .clicked()
            {
                let settings = self.app.settings.clone();
                self.start_device_op("Apply settings", DeviceOp::Apply(settings));
            }
            if ui
                .add_enabled(has_printer, egui::Button::new("Save"))
                .clicked()
            {
                self.save_settings();
            }
            if ui
                .add_enabled(has_printer, egui::Button::new("Load"))
                .on_hover_text("Reload the saved settings and the Windows printer settings")
                .clicked()
            {
                self.reload_settings();
            }
            if ui.button("Defaults").clicked() {
                self.app.reset_settings();
                self.text_edits.clear();
            }
            if self.app.has_unsaved_changes() {
                ui.label(RichText::new("modified").color(Color32::YELLOW));
            }
            if self.selected_busy() {
                ui.spinner();
            }
        });
        ui.horizontal(|ui| {
            ui.label("INI file");
            ui.text_edit_singleline(&mut self.ini_path);
            ui.checkbox(&mut self.export_secrets, "Export secrets")
                .on_hover_text("Include the Wi-Fi key in the exported file (stored in plain text)");
            if ui.button("Export").clicked() {
                self.export_ini();
            }
            if ui.button("Import").clicked() {
                self.import_ini();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("settings_grid")
                .num_columns(2)
                .spacing([24.0, 12.0])
                .show(ui, |ui| {
                    for def in defs_in(self.settings_section) {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(def.label).strong());
                            ui.label(RichText::new(def.help).small().weak());
                            ui.horizontal(|ui| setting_badges(ui, def));
                        });
                        self.setting_widget(ui, def);
                        ui.end_row();
                    }
                });
        });
    }

    fn export_ini(&mut self) {
        let path = self.ini_path.clone();
        let text = if self.export_secrets {
            self.app.settings.to_ini()
        } else {
            self.app.settings.to_ini_without_secrets()
        };
        match std::fs::write(&path, text) {
            Ok(()) => self.report_success(format!("Wrote {path}")),
            Err(e) => self.report_error(format!("Cannot write {path}: {e}")),
        }
    }

    fn import_ini(&mut self) {
        let path = self.ini_path.clone();
        match std::fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read {path}: {e}"))
            .and_then(|text| PrinterSettings::from_ini(&text))
        {
            Ok(settings) => {
                self.app.settings = settings;
                self.app.dirty = true;
                self.text_edits.clear();
                self.report_success(format!("Imported {path} (not saved yet)"));
            }
            Err(e) => self.report_error(format!("Import failed: {e}")),
        }
    }

    fn setting_widget(&mut self, ui: &mut egui::Ui, def: &SettingDef) {
        let current = self
            .app
            .settings
            .get(def.id)
            .cloned()
            .unwrap_or(SettingValue::Number(0));
        let mut changed: Option<SettingValue> = None;
        match def.kind {
            Kind::Toggle => {
                let mut on = current.as_bool();
                let label = if on { "On" } else { "Off" };
                if ui.checkbox(&mut on, label).changed() {
                    changed = Some(SettingValue::Bool(on));
                }
            }
            Kind::Enum(choices) => {
                let first = choices.first().map(|c| c.value).unwrap_or(0);
                let mut value = current.as_u32().unwrap_or(first);
                let selected = choices
                    .iter()
                    .find(|c| c.value == value)
                    .map(|c| c.label)
                    .unwrap_or("?");
                egui::ComboBox::from_id_salt(def.id)
                    .selected_text(selected)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut value, choice.value, choice.label);
                        }
                    });
                if Some(value) != current.as_u32() {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Number {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_u32().unwrap_or(min);
                let old = value;
                if max.saturating_sub(min) > 255 {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut value)
                                .range(min..=max)
                                .speed(step.max(1) as f64),
                        );
                        if !unit.is_empty() {
                            ui.label(unit);
                        }
                    });
                } else {
                    ui.add(
                        egui::Slider::new(&mut value, min..=max)
                            .step_by(step.max(1) as f64)
                            .suffix(format!(" {unit}")),
                    );
                }
                if value != old {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Text { secret, .. } => {
                // Show the text being typed even while it does not validate
                // yet (e.g. a half-typed IP address); the setting keeps its
                // last valid value until then.
                let mut text = match self.text_edits.get(def.id) {
                    Some((text, _)) => text.clone(),
                    None => current.as_str().unwrap_or("").to_string(),
                };
                ui.vertical(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .password(secret)
                            .desired_width(280.0),
                    );
                    if response.changed() {
                        match self
                            .app
                            .set_setting(def.id, SettingValue::Text(text.clone()))
                        {
                            Ok(()) => {
                                self.text_edits.remove(def.id);
                            }
                            Err(e) => {
                                self.text_edits.insert(def.id, (text, e));
                            }
                        }
                    }
                    if let Some((_, error)) = self.text_edits.get(def.id) {
                        ui.colored_label(Color32::LIGHT_RED, RichText::new(error).small());
                    }
                    if secret {
                        ui.label(
                            RichText::new(
                                "Not stored in the Windows printer settings; apply it to the \
                                 printer from here.",
                            )
                            .small()
                            .weak(),
                        );
                    }
                });
            }
        }
        if let Some(value) = changed {
            if let Err(e) = self.app.set_setting(def.id, value) {
                self.report_error(format!("{}: {e}", def.label));
            }
        }
    }

    // -- Tools ----------------------------------------------------------

    fn tools_page(&mut self, ui: &mut egui::Ui) {
        let ready = self.device_ready();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Tools");
                if self.selected_busy() {
                    ui.spinner();
                }
            });
            ui.add_space(6.0);

            ui.group(|ui| {
                ui.label(RichText::new("Test page").strong());
                ui.horizontal(|ui| {
                    ui.label("Title");
                    ui.text_edit_singleline(&mut self.app.test_page.title);
                });
                ui.horizontal(|ui| {
                    ui.label("Subtitle");
                    ui.text_edit_singleline(&mut self.app.test_page.subtitle);
                });
                ui.horizontal(|ui| {
                    ui.label("Body");
                    ui.text_edit_multiline(&mut self.app.test_page.body);
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.app.test_page.bold, "Bold");
                    ui.checkbox(&mut self.app.test_page.align_center, "Centered");
                    ui.checkbox(&mut self.app.test_page.cut, "Cut");
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.feed)
                            .range(0..=10)
                            .prefix("feed "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.width)
                            .range(1..=8)
                            .prefix("w "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.height)
                            .range(1..=8)
                            .prefix("h "),
                    );
                });
                if ui
                    .add_enabled(ready, egui::Button::new("Print test page"))
                    .clicked()
                {
                    let page = self.app.test_page.clone();
                    self.start_device_op("Test page", DeviceOp::PrintTest(page));
                }
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Text and formatting").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("align")
                        .selected_text(["Left", "Center", "Right"][self.tools.align.min(2)])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["Left", "Center", "Right"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.align, i, *name);
                            }
                        });
                    ui.checkbox(&mut self.tools.bold, "Bold");
                    ui.checkbox(&mut self.tools.inverse, "Inverse");
                    ui.add(egui::Slider::new(&mut self.tools.width, 1..=8).text("width"));
                    ui.add(egui::Slider::new(&mut self.tools.height, 1..=8).text("height"));
                    ui.add(egui::Slider::new(&mut self.tools.underline, 0..=2).text("underline"));
                });
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.text);
                    if ui.add_enabled(ready, egui::Button::new("Print")).clicked() {
                        let data = self.text_escpos();
                        self.start_device_op("Print text", DeviceOp::Write(data));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Barcode").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("barcode_kind")
                        .selected_text(BARCODE_KINDS[self.tools.barcode_kind.min(8)].0)
                        .show_ui(ui, |ui| {
                            for (i, (name, _)) in BARCODE_KINDS.iter().enumerate() {
                                ui.selectable_value(&mut self.tools.barcode_kind, i, *name);
                            }
                        });
                    ui.text_edit_singleline(&mut self.tools.barcode_data);
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_height)
                            .range(1..=255)
                            .prefix("h "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_width)
                            .range(1..=6)
                            .prefix("w "),
                    );
                    if ui
                        .add_enabled(ready, egui::Button::new("Print barcode"))
                        .clicked()
                    {
                        match self.barcode_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print barcode", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("Barcode: {e}")),
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("QR code").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.qr_data);
                    ui.add(egui::Slider::new(&mut self.tools.qr_module, 1..=16).text("module"));
                    egui::ComboBox::from_id_salt("qr_ec")
                        .selected_text(["L", "M", "Q", "H"][self.tools.qr_ec.min(3)])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["L", "M", "Q", "H"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.qr_ec, i, *name);
                            }
                        });
                    if ui
                        .add_enabled(ready, egui::Button::new("Print QR"))
                        .clicked()
                    {
                        match self.qr_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print QR code", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("QR code: {e}")),
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Feed and cut").strong());
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.tools.feed, 0..=10).text("feed"));
                    ui.checkbox(&mut self.tools.cut_full, "Full cut");
                    if ui
                        .add_enabled(ready, egui::Button::new("Feed + cut"))
                        .clicked()
                    {
                        let mode = if self.tools.cut_full {
                            CutMode::Full
                        } else {
                            CutMode::Partial
                        };
                        let feed = self.tools.feed;
                        self.start_device_op("Feed + cut", DeviceOp::FeedCut { feed, mode });
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Raw data").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.hex);
                    if ui
                        .add_enabled(ready, egui::Button::new("Send hex"))
                        .clicked()
                    {
                        let hex = self.tools.hex.clone();
                        self.start_device_op("Send hex", DeviceOp::SendHex(hex));
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Send text"))
                        .clicked()
                    {
                        let text = self.tools.text.clone().into_bytes();
                        self.start_device_op("Send text", DeviceOp::Write(text));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Logo").strong());
                ui.horizontal(|ui| {
                    ui.label("Image file");
                    ui.text_edit_singleline(&mut self.tools.logo_path);
                    if ui
                        .add_enabled(ready, egui::Button::new("Print logo"))
                        .clicked()
                    {
                        let path = self.tools.logo_path.clone();
                        if path.trim().is_empty() {
                            self.toast("Choose an image file first", false);
                        } else {
                            let paper_width_mm = self.app.settings.get_u32("paper_width");
                            self.start_device_op(
                                "Print logo",
                                DeviceOp::Logo {
                                    path,
                                    paper_width_mm,
                                },
                            );
                        }
                    }
                });
                ui.label(
                    RichText::new(format!(
                        "Transparent areas print white. Images are scaled to the paper width; \
                         at most {} dots tall.",
                        logo::MAX_LOGO_ROWS
                    ))
                    .small()
                    .weak(),
                );
            });
        });
    }

    fn text_escpos(&self) -> Vec<u8> {
        let mut esc = EscPos::new();
        esc.init()
            .align(match self.tools.align {
                1 => rongta_escpos::Align::Center,
                2 => rongta_escpos::Align::Right,
                _ => rongta_escpos::Align::Left,
            })
            .bold(self.tools.bold)
            .inverse(self.tools.inverse)
            .underline(self.tools.underline)
            .size(self.tools.width, self.tools.height)
            .line(&self.tools.text)
            .feed(2);
        esc.into_bytes()
    }

    fn barcode_escpos(&self) -> Result<Vec<u8>, String> {
        let kind = BARCODE_KINDS[self.tools.barcode_kind.min(BARCODE_KINDS.len() - 1)].1;
        let mut esc = EscPos::new();
        esc.init();
        esc.barcode(
            kind,
            self.tools.barcode_data.as_bytes(),
            self.tools.barcode_height,
            self.tools.barcode_width,
        )
        .map_err(|e| e.to_string())?
        .feed(2);
        Ok(esc.into_bytes())
    }

    fn qr_escpos(&self) -> Result<Vec<u8>, String> {
        let ec = match self.tools.qr_ec {
            0 => QrErrorCorrection::Low,
            1 => QrErrorCorrection::Medium,
            2 => QrErrorCorrection::Quartile,
            _ => QrErrorCorrection::High,
        };
        let mut esc = EscPos::new();
        esc.init();
        esc.qr(self.tools.qr_data.as_bytes(), self.tools.qr_module, ec)
            .map_err(|e| e.to_string())?
            .feed(2);
        Ok(esc.into_bytes())
    }

    // -- Status ---------------------------------------------------------

    fn status_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Status");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.device_ready(), egui::Button::new("Query status"))
                .clicked()
            {
                self.start_device_op("Query status", DeviceOp::QueryStatus);
            }
            if self.selected_busy() {
                ui.spinner();
            }
        });
        ui.separator();
        match self.app.status {
            Some(report) => status_grid(ui, &report),
            None if self.app.status_raw.is_some() => {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "The last status query failed: the printer state is unknown.",
                );
            }
            None => {
                ui.label("No status queried yet.");
            }
        }
        if let Some(raw) = self.app.status_raw {
            ui.add_space(6.0);
            ui.label(RichText::new("Raw answers (DLE EOT 1..4)").strong());
            let text = raw
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    format!(
                        "{}: {}",
                        i + 1,
                        b.map(|v| format!("{v:02X}")).unwrap_or_else(|| "--".into())
                    )
                })
                .collect::<Vec<_>>()
                .join("   ");
            ui.label(RichText::new(text).monospace());
        }
    }

    // -- Windows integration --------------------------------------------

    fn windows_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Windows printers");
        ui.label(
            "Install the port monitor and the UniDrv driver, then create one normal Windows \
             print queue per connected printer. Printer settings are also exposed in the \
             Windows printer property sheets.",
        );
        ui.separator();
        ui.label(RichText::new("Driver variants").strong());
        egui::Grid::new("driver_variants")
            .num_columns(4)
            .spacing([18.0, 2.0])
            .show(ui, |ui| {
                for variant in rongta_driver::DRIVER_VARIANTS {
                    ui.label(variant.name);
                    ui.label(format!("{} mm", variant.paper_width_mm));
                    ui.label(format!("{} dpi", variant.dpi));
                    ui.label(format!("{} dots", variant.max_dots));
                    ui.end_row();
                }
            });
        ui.label(format!(
            "{} setting(s) of this printer are exposed in the Windows property sheets.",
            self.app.settings.gpd_features().len() + self.app.settings.action_gpd_features().len()
        ));
        ui.separator();
        #[cfg(windows)]
        self.windows_controls(ui);
        #[cfg(not(windows))]
        {
            ui.label(
                RichText::new("This page is available in the Windows build only.")
                    .color(Color32::YELLOW),
            );
            ui.label("The GUI and the settings pages work on every platform; driver and queue installation needs Windows.");
        }
    }

    #[cfg(windows)]
    fn windows_controls(&mut self, ui: &mut egui::Ui) {
        let busy = self.jobs.is_running(&JobKey::Windows);
        if self.monitor_state.is_none() && !busy {
            self.check_monitor();
        }
        let busy = self.jobs.is_running(&JobKey::Windows);
        ui.horizontal(|ui| {
            ui.label("Port monitor:");
            match &self.monitor_state {
                None => {
                    ui.label(RichText::new("checking...").weak());
                }
                Some(Ok(true)) => {
                    ui.colored_label(Color32::LIGHT_GREEN, "installed");
                }
                Some(Ok(false)) => {
                    ui.colored_label(Color32::LIGHT_RED, "not installed");
                }
                Some(Err(e)) => {
                    ui.colored_label(Color32::YELLOW, format!("unknown ({e})"));
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("Check")).clicked() {
                self.check_monitor();
            }
            if busy {
                ui.spinner();
            }
        });
        let install_dir = rongta_driver::install::install_dir();
        let source_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.to_path_buf()));
        ui.label(
            RichText::new(format!(
                "The port monitor is installed from the Rongta program folder ({}). The program \
                 files are first copied there from the folder of this program ({}); only run \
                 the installation from a folder that only administrators can change.",
                install_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|e| e.clone()),
                source_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "unknown".into()),
            ))
            .small()
            .weak(),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Install port monitor"))
                .clicked()
            {
                self.install_monitor();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Install driver + create queues"))
                .clicked()
            {
                self.install_all();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("List queues"))
                .clicked()
            {
                self.list_queues();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Remove all Rongta queues"))
                .clicked()
            {
                self.confirm = Some(Confirm::RemoveQueues);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                ui.label(RichText::new(&self.windows_output).monospace());
            });
    }

    #[cfg(windows)]
    fn start_windows_task(
        &mut self,
        label: &str,
        work: impl FnOnce() -> WindowsOutcome + Send + 'static,
    ) {
        if let Err(e) = self
            .jobs
            .start(JobKey::Windows, label, move || JobOutput::Windows(work()))
        {
            self.toast(e, false);
        }
    }

    #[cfg(windows)]
    fn check_monitor(&mut self) {
        self.start_windows_task("Checking the port monitor", || WindowsOutcome {
            ok: true,
            quiet: true,
            monitor: Some(monitor_state()),
            ..Default::default()
        });
    }

    #[cfg(windows)]
    fn install_monitor(&mut self) {
        use rongta_driver::install::{
            install_monitor, install_program_files, installed_monitor_dll, InstallReport,
            MonitorInstall,
        };
        self.start_windows_task("Installing the port monitor", || {
            // Copy the shipped files into the admin-only program folder,
            // then register the monitor from there (never from a path the
            // user typed).
            let mut report = InstallReport::default();
            install_program_files(&mut report);
            let mut output = report.summary();
            let result = installed_monitor_dll().and_then(|dll| install_monitor(&dll));
            let (ok, message) = match result {
                Ok(outcome) => {
                    let text = match outcome {
                        MonitorInstall::Registered => "Port monitor installed",
                        MonitorInstall::UpToDate => "Port monitor is installed and up to date",
                        MonitorInstall::RestartRequired => {
                            "Port monitor updated; restart the Print Spooler service (or \
                             Windows) to load it"
                        }
                    };
                    output.push_str(text);
                    output.push('\n');
                    if report.ok() {
                        (true, text.to_string())
                    } else {
                        (
                            false,
                            format!("{text}, but installing the program files had errors"),
                        )
                    }
                }
                Err(e) => {
                    output.push_str(&format!("error: {e}\n"));
                    (false, format!("Installing the port monitor failed: {e}"))
                }
            };
            WindowsOutcome {
                output: Some(output),
                message,
                ok,
                monitor: Some(monitor_state()),
                ..Default::default()
            }
        });
    }

    #[cfg(windows)]
    fn install_all(&mut self) {
        if self.app.has_unsaved_changes() {
            self.app.log.push(LogEntry::info(
                "Unsaved setting changes are not used for the new queues; save them first",
            ));
        }
        // Stored settings (INI plus the Windows port values) per printer,
        // read here because they live in GUI-owned state.
        let printers = self.app.printers.clone();
        let settings: Vec<(UsbPrinter, PrinterSettings)> = printers
            .iter()
            .map(|p| (p.clone(), self.stored_settings(&p.port_name)))
            .collect();
        self.start_windows_task("Installing Windows printers", move || {
            let report = rongta_driver::install::install_all(None, &printers, |printer| {
                settings
                    .iter()
                    .find(|(p, _)| p.id == printer.id && p.path == printer.path)
                    .map(|(_, s)| s.clone())
                    .unwrap_or_default()
            });
            let ok = report.ok();
            let mut message = if ok {
                format!(
                    "Windows printers installed ({} queue(s))",
                    report.queues.len()
                )
            } else {
                "Installation had errors; see the Windows printers page".to_string()
            };
            if report.restart_required {
                message.push_str("; restart the Print Spooler service to load the port monitor");
            }
            WindowsOutcome {
                output: Some(report.summary()),
                message,
                ok,
                monitor: Some(monitor_state()),
                registry_changed: true,
                ..Default::default()
            }
        });
    }

    /// Settings stored for `port`: its INI file (or the default profile),
    /// with the Windows port registry values laid over it.
    #[cfg(windows)]
    fn stored_settings(&self, port: &str) -> PrinterSettings {
        let mut settings = self
            .app
            .load_settings_for(port)
            .or_else(|| self.app.load_default_settings())
            .unwrap_or_default();
        if portsync::port_exists(port) {
            let overrides = self.app.registry_overrides(port, &portsync::read(port));
            portsync::overlay(&mut settings, &overrides);
        }
        settings
    }

    #[cfg(windows)]
    fn list_queues(&mut self) {
        self.start_windows_task(
            "Listing queues",
            || match rongta_driver::install::list_queues() {
                Ok(queues) => WindowsOutcome {
                    output: Some(if queues.is_empty() {
                        "no Rongta queues".into()
                    } else {
                        queues.join("\n")
                    }),
                    ok: true,
                    quiet: true,
                    ..Default::default()
                },
                Err(e) => WindowsOutcome {
                    output: Some(e.clone()),
                    message: format!("Listing queues failed: {e}"),
                    ..Default::default()
                },
            },
        );
    }

    #[cfg(windows)]
    fn remove_queues(&mut self) {
        self.start_windows_task("Removing queues", || {
            match rongta_driver::install::remove_all_queues() {
                Ok(removed) => WindowsOutcome {
                    output: Some(if removed.is_empty() {
                        "no Rongta queues".into()
                    } else {
                        format!("removed:\n{}", removed.join("\n"))
                    }),
                    message: format!("Removed {} queue(s)", removed.len()),
                    ok: true,
                    ..Default::default()
                },
                // The error lists what was removed and what failed.
                Err(e) => WindowsOutcome {
                    output: Some(e.clone()),
                    message: format!("Removing queues failed: {e}"),
                    ..Default::default()
                },
            }
        });
    }

    #[cfg(not(windows))]
    fn remove_queues(&mut self) {
        self.toast("Queues can only be removed on Windows", false);
    }

    // -- Log ------------------------------------------------------------

    fn log_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Activity");
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.app.log.clear();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for entry in &self.app.log {
                    let color = match entry.kind {
                        LogKind::Error => Color32::LIGHT_RED,
                        LogKind::Success => Color32::LIGHT_GREEN,
                        LogKind::Sent => Color32::LIGHT_BLUE,
                        LogKind::Received => Color32::LIGHT_YELLOW,
                        LogKind::Info => Color32::GRAY,
                    };
                    ui.colored_label(color, &entry.message);
                }
            });
    }
}

impl eframe::App for RongtaGui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

#[cfg(windows)]
fn monitor_state() -> Result<bool, String> {
    rongta_driver::install::monitor_registered().map_err(|e| e.to_string())
}

const BARCODE_KINDS: [(&str, BarcodeKind); 9] = [
    ("UPC-A", BarcodeKind::UpcA),
    ("UPC-E", BarcodeKind::UpcE),
    ("EAN13", BarcodeKind::Ean13),
    ("EAN8", BarcodeKind::Ean8),
    ("Code39", BarcodeKind::Code39),
    ("ITF", BarcodeKind::Itf),
    ("Codabar", BarcodeKind::Codabar),
    ("Code93", BarcodeKind::Code93),
    ("Code128", BarcodeKind::Code128),
];

/// List entry for a printer; printers that share a serial number with
/// another device are flagged.
fn printer_label(printer: &UsbPrinter) -> RichText {
    let mut text = format!(
        "{}\n{:04X}:{:04X}  {}",
        printer.model.as_deref().unwrap_or("Unknown"),
        printer.vid,
        printer.pid,
        printer.port_name
    );
    if printer.serial_conflict {
        text.push_str("\nduplicate serial number: identified by USB port");
        RichText::new(text).color(Color32::YELLOW)
    } else {
        RichText::new(text)
    }
}

/// Where a setting takes effect.
fn setting_badges(ui: &mut egui::Ui, def: &SettingDef) {
    if def.gpd != Gpd::Hidden {
        ui.label(
            RichText::new("Windows property sheet")
                .small()
                .color(Color32::from_rgb(120, 170, 220)),
        );
    }
    if def.action {
        ui.label(
            RichText::new("end-of-job action")
                .small()
                .color(Color32::LIGHT_YELLOW),
        );
        return;
    }
    match def.apply {
        rongta_settings::Apply::EscPos => {
            ui.label(
                RichText::new("sent to printer")
                    .small()
                    .color(Color32::LIGHT_GREEN),
            );
        }
        rongta_settings::Apply::Composite => {}
        rongta_settings::Apply::Stored => {
            ui.label(
                RichText::new("device configuration")
                    .small()
                    .color(Color32::GRAY),
            );
        }
    }
}

fn status_grid(ui: &mut egui::Ui, report: &StatusReport) {
    let flag = |ui: &mut egui::Ui, on: bool, text: &str| {
        if on {
            ui.colored_label(Color32::LIGHT_RED, text);
        } else {
            ui.colored_label(Color32::LIGHT_GREEN, format!("{text}: ok"));
        }
    };
    ui.label(RichText::new(report.summary()).strong());
    ui.add_space(6.0);
    egui::Grid::new("status")
        .num_columns(2)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            ui.label("Printer");
            ui.horizontal(|ui| {
                if report.printer.online {
                    ui.colored_label(Color32::LIGHT_GREEN, "online");
                } else {
                    ui.colored_label(Color32::LIGHT_RED, "offline");
                }
                flag(ui, report.printer.waiting_recovery, "waiting recovery");
                flag(ui, report.printer.feed_button, "feed button");
                ui.label(
                    RichText::new(format!(
                        "drawer pin 3: {}",
                        if report.printer.drawer_pin3_high {
                            "high"
                        } else {
                            "low"
                        }
                    ))
                    .color(Color32::GRAY),
                );
            });
            ui.end_row();
            ui.label("Offline cause");
            ui.horizontal(|ui| {
                flag(ui, report.offline.cover_open, "cover open");
                flag(ui, report.offline.paper_end, "paper end");
                flag(ui, report.offline.error, "error");
                flag(ui, report.offline.feeding_by_button, "feed button");
            });
            ui.end_row();
            ui.label("Error");
            ui.horizontal(|ui| {
                flag(ui, report.error.cutter_error, "cutter error");
                flag(ui, report.error.unrecoverable, "unrecoverable");
                flag(ui, report.error.auto_recoverable, "auto recoverable");
                flag(ui, report.error.recoverable, "recoverable");
            });
            ui.end_row();
            ui.label("Paper");
            ui.horizontal(|ui| {
                flag(ui, report.paper.near_end, "near end");
                flag(ui, report.paper.paper_end, "paper end");
            });
            ui.end_row();
        });
}

// ---------------------------------------------------------------------------
// Demo backend
// ---------------------------------------------------------------------------

struct DemoBackend {
    printers: Vec<UsbPrinter>,
}

impl DemoBackend {
    fn new() -> Self {
        let make = |serial: &str, port: u8, model: &str, vid: u16, pid: u16| {
            let path = format!(
                r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#5&2a5d1e1&0&{port}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            );
            let instance = format!(r"USB\VID_{vid:04X}&PID_{pid:04X}\5&2a5d1e1&0&{port}");
            let id1284 =
                Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};CMD:ESC/POS;SN:{serial};"));
            UsbPrinter::new(path, instance, vid, pid, Some(&id1284))
        };
        let mut printers = vec![
            make("DEMO0001", 1, "RP80", 0x0dd4, 0x0285),
            // Two clones with the same serial number.
            make("CLONE", 2, "RP80", 0x0dd4, 0x0285),
            make("CLONE", 3, "RP58", 0x0fe6, 0x811e),
        ];
        // What rongta_usb::enumerate() does for shared serials.
        for printer in printers.iter_mut().skip(1) {
            printer.serial_conflict = true;
            printer.id = printer.instance_id();
            printer.port_name = printer.id.port_name();
        }
        DemoBackend { printers }
    }
}

impl Backend for DemoBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        Ok(Box::new(DemoConnection {
            path: printer.path.clone(),
        }))
    }
}

struct DemoConnection {
    path: String,
}

impl Connection for DemoConnection {
    fn write_all(&mut self, _data: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        // Valid DLE EOT answers (fixed bits 0x12): online, no errors,
        // paper near end.
        let request = data.last().copied().unwrap_or(0);
        Ok(vec![match request {
            4 => 0x1E,
            _ => 0x12,
        }])
    }
    fn device_path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::is_status_byte;
    use rongta_settings::{PrinterSettings, SETTING_DEFS};

    /// Headless demo GUI with its settings in a private folder.
    fn demo_gui(tag: &str) -> RongtaGui {
        let mut gui = RongtaGui::headless(true);
        let dir =
            std::env::temp_dir().join(format!("rongta-gui-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        gui.app.settings_dir = dir;
        gui
    }

    #[test]
    fn every_page_renders_headless() {
        self_check(true).unwrap();
    }

    #[test]
    fn setting_table_is_visible_to_the_ui() {
        // Every definition must be renderable, i.e. have a value in defaults.
        let settings = PrinterSettings::default();
        for def in SETTING_DEFS {
            assert!(settings.get(def.id).is_some(), "no default for {}", def.id);
        }
    }

    #[test]
    fn demo_printers_are_unique_and_flag_shared_serials() {
        let gui = demo_gui("unique");
        let printers = &gui.app.printers;
        assert_eq!(printers.len(), 3);
        for (i, a) in printers.iter().enumerate() {
            for b in &printers[i + 1..] {
                assert_ne!(a.port_name, b.port_name);
                assert_ne!(a.id, b.id);
            }
        }
        assert!(!printers[0].serial_conflict);
        assert!(printers[1].serial_conflict && printers[2].serial_conflict);
        // Several printers: nothing is selected implicitly.
        assert_eq!(gui.app.selected, None);
    }

    #[test]
    fn demo_status_answers_are_valid() {
        let mut conn = DemoConnection {
            path: String::new(),
        };
        for request in 1..=4u8 {
            let answer = conn.query(&[0x10, 0x04, request], Duration::ZERO).unwrap();
            assert_eq!(answer.len(), 1);
            assert!(is_status_byte(answer[0]), "request {request}");
        }
    }

    #[test]
    fn status_query_runs_as_a_job_and_stores_the_report() {
        let mut gui = demo_gui("status");
        gui.select_printer(0);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.jobs.is_idle());
        let report = gui.app.status.expect("status");
        assert!(report.printer.online);
        assert!(report.paper.near_end);
        assert!(gui.app.last_error.is_none());
    }

    #[test]
    fn failed_operations_reach_the_activity_log() {
        let mut gui = demo_gui("errors");
        gui.select_printer(0);
        gui.start_device_op(
            "Print logo",
            DeviceOp::Logo {
                path: "/nonexistent/logo.png".into(),
                paper_width_mm: 80,
            },
        );
        gui.poll_jobs();
        let last = gui.app.log.last().expect("log entry");
        assert_eq!(last.kind, LogKind::Error);
        assert!(last.message.starts_with("Print logo failed"));
        assert!(gui.app.last_error.is_some());
        assert!(gui.toast.as_ref().is_some_and(|t| !t.ok));
    }

    #[test]
    fn one_operation_per_device_at_a_time() {
        let mut gui = demo_gui("busy");
        gui.select_printer(0);
        let key = JobKey::device(gui.app.selected_printer().unwrap());
        gui.jobs.running.insert(key, "Something".into());
        assert!(!gui.device_ready());
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        // Refused: nothing new queued.
        assert!(gui.jobs.rx.try_recv().is_err());
        assert!(gui.toast.as_ref().is_some_and(|t| !t.ok));
    }

    #[test]
    fn switching_printers_with_unsaved_changes_asks_first() {
        let mut gui = demo_gui("switch");
        gui.select_printer(0);
        gui.app.set_setting("buzzer", SettingValue::Number(1)).ok();
        gui.app.dirty = true;
        let edited = gui.app.settings.clone();
        gui.request_select(1);
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert_eq!(
            gui.confirm,
            Some(Confirm::SwitchPrinter(
                gui.app.printers[1].port_name.clone()
            ))
        );
        // Refresh keeps the edits and the selection.
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert!(gui.app.has_unsaved_changes());
        // Re-selecting the same printer keeps them too.
        gui.request_select(0);
        assert!(gui.app.has_unsaved_changes());
    }

    #[test]
    fn invalid_text_is_kept_for_editing_but_not_stored() {
        let mut gui = demo_gui("text");
        let Some(def) = SETTING_DEFS.iter().find(|d| {
            matches!(
                d.kind,
                Kind::Text {
                    format: rongta_settings::TextFormat::Ipv4,
                    ..
                }
            )
        }) else {
            return;
        };
        let before = gui.app.settings.get(def.id).cloned();
        let err = gui
            .app
            .set_setting(def.id, SettingValue::Text("192.168.".into()));
        assert!(err.is_err());
        assert_eq!(gui.app.settings.get(def.id).cloned(), before);
        gui.text_edits.clear();
    }

    #[test]
    fn barcode_and_qr_errors_are_reported() {
        let mut gui = demo_gui("codes");
        gui.tools.qr_data.clear();
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "x".repeat(rongta_escpos::QR_MAX_DATA + 1);
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "hello".into();
        assert!(gui.qr_escpos().is_ok());
        // EAN-13 needs digits.
        gui.tools.barcode_kind = 2;
        gui.tools.barcode_data = "not digits".into();
        assert!(gui.barcode_escpos().is_err());
        gui.tools.barcode_kind = 8;
        gui.tools.barcode_data = "ABC-123".into();
        assert!(gui.barcode_escpos().is_ok());
    }

    #[test]
    fn panicking_jobs_are_reported() {
        let mut gui = demo_gui("panic");
        gui.jobs
            .start(JobKey::Enumerate, "Refresh", || panic!("boom"))
            .unwrap();
        gui.poll_jobs();
        assert!(gui.jobs.is_idle());
        assert!(gui
            .app
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("boom")));
    }

    #[cfg(not(windows))]
    #[test]
    fn saving_without_a_windows_port_reports_success() {
        let mut gui = demo_gui("save");
        gui.select_printer(0);
        gui.app.dirty = true;
        assert!(gui.save_settings());
        assert!(!gui.app.has_unsaved_changes());
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        let _ = std::fs::remove_dir_all(&gui.app.settings_dir);
    }
}
