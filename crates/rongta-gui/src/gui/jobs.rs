//! Work on other threads: what can run, what it produces and how it is run.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;

use rongta_app::sim::{demo_printers, Sim, SimBackend};
use rongta_app::{App, Backend, Connection, LogEntry, StoredLogoError, TestPage, UsbBackend};
use rongta_driver::queues::QueueInfo;
use rongta_escpos::{guard, CutMode, StatusReport};
use rongta_image::logo;
use rongta_image::stored_logos::LogoList;
use rongta_settings::PrinterSettings;
use rongta_usb::{normalize_device_key, NotAllowedPrinter, UsbPrinter};

use super::logos::{LogoAttempt, LogoChange, LogoDraft};
use super::queue_panel::QueueOutcome;

/// Which backend new jobs use. Each job creates its own backend on its
/// worker thread.
#[derive(Clone)]
pub(super) enum BackendKind {
    Usb,
    /// Simulated printers. Every job gets the same state and record.
    Demo(Sim),
}

impl BackendKind {
    pub(super) fn make(&self) -> Box<dyn Backend> {
        match self {
            BackendKind::Usb => Box::new(UsbBackend),
            BackendKind::Demo(sim) => Box::new(SimBackend::with(demo_printers(), sim.clone())),
        }
    }
}

/// Resource a job uses exclusively. Only one job per key runs at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum JobKey {
    /// USB enumeration (Refresh).
    Enumerate,
    /// One device, by normalized interface path.
    Device(String),
    LogoFiles(String),
    /// Spooler / installation tasks.
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows,
    /// Reading or writing the Windows settings of a print queue.
    Queue,
    /// Looking for connected printers that are not allowed yet.
    NotAllowed,
    /// Reading which account this program runs as.
    Account,
}

impl JobKey {
    pub(super) fn device(printer: &UsbPrinter) -> Self {
        JobKey::Device(normalize_device_key(&printer.path))
    }
}

/// One operation on a printer, run by [`run_device_op`].
pub(super) enum DeviceOp {
    Write(Vec<u8>),
    SendHex(String),
    PrintTest(TestPage),
    Initialize,
    FeedCut {
        feed: u8,
        mode: CutMode,
    },
    SelfTest,
    Apply(PrinterSettings),
    ApplyGroup(PrinterSettings, rongta_settings::ConfigGroup),
    QueryCounter,
    PrintStoredLogo(u32),
    UploadLogos(LogoList),
    ClearLogos,
    QueryStatus,
    Logo {
        path: String,
        paper_width_mm: u32,
    },
    /// Data that a page made (see [`print_page`]).
    Page {
        data: Vec<u8>,
        private: bool,
    },
}

/// What a device operation produced.
pub(super) struct DeviceOutcome {
    pub(super) printer: UsbPrinter,
    pub(super) result: Result<(), String>,
    pub(super) log: Vec<LogEntry>,
    pub(super) status_query: bool,
    pub(super) status: Option<StatusReport>,
    pub(super) status_raw: Option<[Option<u8>; 4]>,
    pub(super) applied: Option<AppliedSettings>,
    pub(super) logos: Option<LogoAttempt>,
    pub(super) storage_error: Option<String>,
}

pub(super) struct AppliedSettings {
    pub(super) settings: PrinterSettings,
    pub(super) description: String,
}

/// What a Windows installation task produced.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct WindowsOutcome {
    /// New text for the output box.
    pub(super) output: Option<String>,
    /// Summary for the toast and the log.
    pub(super) message: String,
    pub(super) ok: bool,
    /// Do not toast or log a success (background checks).
    pub(super) quiet: bool,
    /// Fresh port monitor state.
    pub(super) monitor: Option<Result<bool, String>>,
    /// Refresh the queue list after installation or removal.
    pub(super) registry_changed: bool,
    pub(super) removal_finished: bool,
}

#[derive(PartialEq, Eq)]
pub(super) enum RemovalRefresh {
    Idle,
    // An enumeration started before removal may still report the old queues.
    WaitingForEarlierRefresh,
    CheckingQueues,
}

pub(super) enum JobOutput {
    /// The rights this program has, and what the user must know about the
    /// account it runs as.
    Account {
        elevated: Option<bool>,
        notice: Option<String>,
    },
    /// Connected printers whose USB ID nobody has allowed yet.
    NotAllowed(Vec<NotAllowedPrinter>),
    /// The USB printers and the Rongta print queues, read together.
    Enumerated(
        Result<Vec<UsbPrinter>, String>,
        Result<Vec<QueueInfo>, String>,
    ),
    Device(Box<DeviceOutcome>),
    LogoFiles(String, LogoDraft, Vec<String>),
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows(WindowsOutcome),
    Queue(QueueOutcome),
}

pub(super) struct JobDone {
    pub(super) key: JobKey,
    pub(super) label: String,
    /// `Err` holds the panic message when the job panicked.
    pub(super) output: Result<JobOutput, String>,
}

/// Runs jobs on worker threads and collects their results.
pub(super) struct Jobs {
    tx: Sender<JobDone>,
    pub(super) rx: Receiver<JobDone>,
    pub(super) running: HashMap<JobKey, String>,
    /// Jobs that must finish before the program ends, with their threads.
    must_finish: HashMap<JobKey, Option<JoinHandle<()>>>,
    /// Woken when a job finishes.
    repaint: Option<egui::Context>,
    /// Run jobs inline (headless self-check and tests).
    synchronous: bool,
}

impl Jobs {
    pub(super) fn new(repaint: Option<egui::Context>, synchronous: bool) -> Self {
        let (tx, rx) = channel();
        Jobs {
            tx,
            rx,
            running: HashMap::new(),
            must_finish: HashMap::new(),
            repaint,
            synchronous,
        }
    }

    pub(super) fn synchronous(&self) -> bool {
        self.synchronous
    }

    pub(super) fn is_running(&self, key: &JobKey) -> bool {
        self.running.contains_key(key)
    }

    pub(super) fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    /// Forget a job whose result has arrived.
    pub(super) fn finished(&mut self, key: &JobKey) {
        self.running.remove(key);
        self.must_finish.remove(key);
    }

    /// The label of a running job that closing the window would cut off.
    pub(super) fn blocks_closing(&self) -> Option<&str> {
        self.must_finish
            .keys()
            .find_map(|key| self.running.get(key))
            .map(String::as_str)
    }

    /// Start `work` unless a job with the same key is running.
    pub(super) fn start(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<(), String> {
        self.spawn(key, label, work).map(|_| ())
    }

    /// [`Jobs::start`] for work whose clean-up must run: the window stays
    /// open for it, and the program waits for its thread before it ends.
    pub(super) fn start_must_finish(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<(), String> {
        let thread = self.spawn(key.clone(), label, work)?;
        self.must_finish.insert(key, thread);
        Ok(())
    }

    fn spawn(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<Option<JoinHandle<()>>, String> {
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
        let thread = if self.synchronous {
            task();
            None
        } else {
            let thread = std::thread::Builder::new()
                .name("rongta-job".into())
                .spawn(task)
                .map_err(|e| format!("cannot start {label}: {e}"))?;
            Some(thread)
        };
        self.running.insert(key, label.to_string());
        Ok(thread)
    }
}

impl Drop for Jobs {
    /// The window can still go away while such a job runs, for example when
    /// it was started in the frame that closes the window.
    fn drop(&mut self) {
        for thread in self.must_finish.drain().filter_map(|(_, thread)| thread) {
            let _ = thread.join();
        }
    }
}

/// What a panic said.
pub(crate) fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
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
pub(super) fn run_device_op(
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
    let mut logos = None;
    let mut record_logos = |change, result: Result<(), StoredLogoError>| {
        let status = result.as_ref().map(|_| ()).map_err(ToString::to_string);
        logos = Some(LogoAttempt {
            change,
            failure: result.err(),
        });
        status
    };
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
                applied = Some(AppliedSettings {
                    settings,
                    description: "the profile's mode settings".into(),
                });
            }
            result
        }
        DeviceOp::ApplyGroup(settings, group) => {
            app.settings = settings.clone();
            let result = app.apply_group(backend, group);
            if result.is_ok() {
                use rongta_settings::ConfigGroup;
                let description = match group {
                    ConfigGroup::PaperSave => "the paper-saving settings".into(),
                    ConfigGroup::PrintWidth => format!("the settings for {}", group.label()),
                    _ => format!("the {} settings", group.label()),
                };
                applied = Some(AppliedSettings {
                    settings,
                    description,
                });
            }
            result
        }
        DeviceOp::QueryCounter => app.query_cutter_counter(backend).map(|_| ()),
        DeviceOp::PrintStoredLogo(slot) => app.print_stored_logo(backend, slot),
        DeviceOp::UploadLogos(list) => {
            let result = list
                .to_nv_logos()
                .map_err(StoredLogoError::NotSent)
                .and_then(|images| app.define_stored_logos(backend, &images));
            record_logos(LogoChange::Upload(list), result)
        }
        DeviceOp::ClearLogos => record_logos(LogoChange::Clear, app.clear_stored_logos(backend)),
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
        DeviceOp::Page { data, private } => print_page(&mut app, backend, &data, private),
    };
    DeviceOutcome {
        printer,
        result,
        log: app.log,
        status_query,
        status: app.status,
        status_raw: app.status_raw,
        applied,
        logos,
        storage_error: None,
    }
}

/// From this size on a print does not fit into the printer's buffer, so that
/// a printer which is not ready takes only its beginning.
const LARGE_PRINT: usize = 16 * 1024;

/// Print what a page made.
///
/// A page asks before it sends a command that changes the printer. What must
/// never be sent is refused here as well, whatever the page did.
///
/// A large print goes only to a printer that does not say it is out of
/// service. It would take the beginning, and after the timeout the next
/// receipt would be read as the missing part of an image. A printer that does
/// not answer gets the print: some models never answer.
fn print_page(
    app: &mut App,
    backend: &mut dyn Backend,
    data: &[u8],
    private: bool,
) -> Result<(), String> {
    let report = guard::inspect(data);
    let refused = report.with_policy(guard::Policy::Refuse).next();
    if let Some(finding) = refused {
        return Err(if private {
            "nothing was sent, because the data holds a command that must not be sent".into()
        } else {
            format!("nothing was sent, because the data holds this: {finding}")
        });
    }
    if data.len() >= LARGE_PRINT {
        let entries = app.log.len();
        match app.query_status(backend) {
            Ok(status) if !status.printer.online => {
                return Err(format!(
                    "nothing was sent, because the printer is not ready ({})",
                    status.summary()
                ));
            }
            Ok(_) => {}
            Err(_) => {
                app.log.truncate(entries);
                app.log.push(LogEntry::info(
                    "The printer did not say whether it is ready. The print is sent all the same.",
                ));
            }
        }
    }
    if private {
        app.write_private(backend, data)
    } else {
        app.write(backend, data)
    }
}

/// Backend that returns a list enumerated earlier (on a worker thread), so
/// [`App::refresh`] can apply it on the UI thread.
pub(super) struct EnumeratedBackend(pub(super) Vec<UsbPrinter>);

impl Backend for EnumeratedBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(std::mem::take(&mut self.0))
    }
    fn open(&mut self, _printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        Err("device access is not available here".into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::demo_gui;
    use super::*;
    use rongta_app::LogKind;

    #[test]
    fn dropping_the_jobs_waits_for_work_that_must_finish() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let (release, wait) = channel::<()>();
        let mut jobs = Jobs::new(None, false);
        let flag = done.clone();
        jobs.start_must_finish(JobKey::Windows, "Installing", move || {
            let _ = wait.recv();
            std::thread::sleep(Duration::from_millis(50));
            flag.store(true, Ordering::SeqCst);
            JobOutput::Windows(WindowsOutcome::default())
        })
        .unwrap();
        release.send(()).unwrap();
        drop(jobs);
        assert!(done.load(Ordering::SeqCst));
    }

    #[test]
    fn print_stored_logo_sends_only_valid_slots() {
        let mut gui = demo_gui("stored_logo");
        gui.select_printer(0);
        let print = |slot| {
            run_device_op(
                gui.backend.clone(),
                gui.app.printers[0].clone(),
                gui.app.timeout,
                DeviceOp::PrintStoredLogo(slot),
            )
        };
        for slot in [1, 64] {
            let outcome = print(slot);
            assert_eq!(outcome.result, Ok(()));
            let sent = outcome
                .log
                .iter()
                .find(|entry| entry.kind == LogKind::Sent)
                .unwrap();
            let prefix = format!("TX 1B 40 1C 70 {slot:02X} 00");
            assert!(sent.message.starts_with(&prefix));
        }
        for slot in [0, 65] {
            let outcome = print(slot);
            assert_eq!(
                outcome.result,
                Err("choose a logo slot from 1 to 64 first".into())
            );
            assert!(outcome.log.iter().all(|entry| entry.kind != LogKind::Sent));
        }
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
}
