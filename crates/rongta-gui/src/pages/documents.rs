//! The documents that wait in the Windows queues of a printer.
//!
//! The page reads the queues on a [`Worker`] when it is opened, when another
//! printer is selected and every few seconds while it is visible. Reading
//! sends nothing to the printer. A change to a document is asked for first
//! and goes through [`rongta_app::jobs`], with the rights of the user.
//!
//! [`Changes`] is the question and the change itself. The troubleshooting
//! page uses it too.

use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::RichText;
use rongta_app::diagnose::{self, Facts, Limits, QueueFacts, Severity, StatusFact};
use rongta_app::jobs::{self, Job, JobState, Queue};
use rongta_usb::UsbPrinter;

use super::{PageAction, PageEnv, Visits, Worker};

/// Time between two readings of the list while the page is visible.
const READ_AGAIN: Duration = Duration::from_secs(5);
/// Documents shown per queue. The first ones hold up the others.
const MAX_SHOWN: usize = 100;

// ---------------------------------------------------------------------------
// What the pages need from Windows
// ---------------------------------------------------------------------------

/// The print queues as the pages use them. Every call can take a while, so
/// it belongs on a [`Worker`].
pub(crate) trait Queues: Send + Sync {
    /// The facts about `printer`, or about a missing printer called `name`.
    fn facts(&self, printer: Option<&UsbPrinter>, name: &str, status: StatusFact) -> Facts;
    /// The documents that are in `queue` now.
    fn documents(&self, queue: &str) -> Result<Vec<Job>, String>;
    fn change(&self, queue: &str, id: u32, change: Change) -> Result<(), String>;
}

/// The queues of this computer.
struct Windows;

impl Queues for Windows {
    fn facts(&self, printer: Option<&UsbPrinter>, name: &str, status: StatusFact) -> Facts {
        match printer {
            Some(printer) => diagnose::gather(printer, status),
            None => diagnose::gather_missing(name),
        }
    }

    fn documents(&self, queue: &str) -> Result<Vec<Job>, String> {
        jobs::list(queue)
    }

    fn change(&self, queue: &str, id: u32, change: Change) -> Result<(), String> {
        let change = match change {
            Change::Cancel => jobs::cancel,
            Change::Pause => jobs::pause,
            Change::Resume => jobs::resume,
            Change::Restart => jobs::restart,
        };
        change(queue, id)
    }
}

/// Made-up queues for the simulated printers, because the demo must not
/// touch real documents. Changes act on the list in memory. The tests use it
/// as well.
pub(crate) struct Simulated(Mutex<Facts>);

impl Simulated {
    pub(crate) fn new(facts: Facts) -> Self {
        Simulated(Mutex::new(facts))
    }

    /// One queue with a document that is stuck and one behind it.
    fn demo() -> Self {
        const PRINTING: u32 = 0x10;
        let now = jobs::now();
        let job = |id, document: &str, age, status| Job {
            id,
            document: document.into(),
            user: "till".into(),
            submitted: Some(now - age),
            position: id,
            pages: 1,
            status,
            ..Job::default()
        };
        let jobs = vec![
            job(1, "Receipt 1041", 400, PRINTING),
            job(2, "Receipt 1042", 150, 0),
        ];
        Simulated::new(Facts {
            printer: String::new(),
            presence: diagnose::Presence::Found,
            network: false,
            usb_port: Some("USB001".into()),
            serial_conflict: false,
            blocked_usb_ids: Vec::new(),
            spooler: diagnose::Spooler::Running,
            queues: Ok(vec![QueueFacts {
                queue: Queue {
                    name: "Demo receipts".into(),
                    driver: "Rongta Receipt 80mm".into(),
                    ports: vec!["USB001".into()],
                    jobs: 2,
                    ..Queue::default()
                },
                jobs: Ok(jobs),
            }]),
            default_printer: Some("Demo receipts".into()),
            status: StatusFact::NotAsked,
            elevated: Some(false),
            now,
        })
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Facts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Queues for Simulated {
    fn facts(&self, printer: Option<&UsbPrinter>, name: &str, status: StatusFact) -> Facts {
        let mut facts = self.lock().clone();
        match printer {
            Some(printer) => {
                facts.printer = printer.port_name.clone();
                facts.serial_conflict = printer.serial_conflict;
            }
            None => {
                facts.printer = name.into();
                facts.presence = diagnose::Presence::Missing;
            }
        }
        facts.status = status;
        facts
    }

    fn documents(&self, queue: &str) -> Result<Vec<Job>, String> {
        let facts = self.lock();
        let queues = facts.queues.as_ref().map_err(Clone::clone)?;
        let queue = queues.iter().find(|q| q.queue.name == queue);
        queue.ok_or("there is no such queue")?.jobs.clone()
    }

    fn change(&self, queue: &str, id: u32, change: Change) -> Result<(), String> {
        const PAUSED: u32 = 0x1;
        let mut facts = self.lock();
        let queues = facts.queues.as_mut().map_err(|e| e.clone())?;
        let queue = queues.iter_mut().find(|q| q.queue.name == queue);
        let entry = queue.ok_or("there is no such queue")?;
        let jobs = entry.jobs.as_mut().map_err(|e| e.clone())?;
        let index = jobs.iter().position(|job| job.id == id);
        let index = index.ok_or("there is no such document")?;
        match change {
            Change::Cancel => {
                jobs.remove(index);
                entry.queue.jobs = entry.queue.jobs.saturating_sub(1);
            }
            Change::Pause => jobs[index].status |= PAUSED,
            Change::Resume => jobs[index].status &= !PAUSED,
            Change::Restart => jobs[index].status = 0,
        }
        Ok(())
    }
}

/// The queues for this run of the program. All pages of the demo share one
/// list.
pub(crate) fn queues(demo: bool) -> Arc<dyn Queues> {
    static DEMO: LazyLock<Arc<Simulated>> = LazyLock::new(|| Arc::new(Simulated::demo()));
    if demo {
        DEMO.clone()
    } else {
        Arc::new(Windows)
    }
}

// ---------------------------------------------------------------------------
// Changing one document
// ---------------------------------------------------------------------------

/// What the user can do with one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Cancel,
    Pause,
    Resume,
    Restart,
}

impl Change {
    /// The changes that make sense for `job` now. While Windows sends a
    /// document it can only be cancelled: the printer would stop in the
    /// middle of an image and take what comes next for the rest of it.
    fn offered(job: &Job) -> &'static [Change] {
        if job.is_being_cancelled() {
            return &[];
        }
        // Whether the queue is paused makes no difference to the document.
        match job.state(false) {
            JobState::Paused => &[Change::Resume, Change::Cancel],
            JobState::Waiting | JobState::Spooling => &[Change::Cancel, Change::Pause],
            JobState::Stopped => &[Change::Cancel, Change::Pause, Change::Restart],
            JobState::Finished | JobState::Kept => &[Change::Cancel, Change::Restart],
            JobState::Printing | JobState::Restarting | JobState::Other => &[Change::Cancel],
            JobState::Deleting => &[],
        }
    }

    /// The words on the button. For a document that Windows only keeps in
    /// the list there is nothing left to cancel.
    pub(crate) fn button(self, job: &Job) -> &'static str {
        match self {
            Change::Cancel if is_kept(job) => "Remove document",
            Change::Cancel => "Cancel document",
            Change::Pause => "Pause",
            Change::Resume => "Resume",
            Change::Restart => "Print again",
        }
    }

    fn question(self, job: &Job) -> &'static str {
        match self {
            Change::Cancel if is_kept(job) => "Remove this document from the queue?",
            Change::Cancel => "Cancel this document?",
            Change::Pause => "Pause this document?",
            Change::Resume => "Resume this document?",
            Change::Restart => "Print this document again?",
        }
    }

    fn consequence(self) -> &'static str {
        match self {
            Change::Cancel => {
                "Windows removes it from the queue. What was not printed yet is lost."
            }
            Change::Pause => {
                "It stays in the queue and prints only after you resume it. The documents behind \
                 it go on."
            }
            Change::Resume => "It prints as soon as it is its turn.",
            Change::Restart => {
                "Windows prints it from its beginning. What was printed already comes out a \
                 second time."
            }
        }
    }

    fn done(self) -> &'static str {
        match self {
            Change::Cancel => "was removed",
            Change::Pause => "is paused",
            Change::Resume => "was resumed",
            Change::Restart => "prints again",
        }
    }
}

fn is_kept(job: &Job) -> bool {
    matches!(job.state(false), JobState::Finished | JobState::Kept)
}

/// The name of a document for the user.
fn title(job: &Job) -> &str {
    if job.document.is_empty() {
        "Document without a name"
    } else {
        &job.document
    }
}

/// Whether two entries are the same document. Windows starts to count again
/// at some point, so the number alone does not tell.
fn same_document(a: &Job, b: &Job) -> bool {
    (a.id, &a.document, &a.user, a.submitted) == (b.id, &b.document, &b.user, b.submitted)
}

/// A change the user was asked about.
#[derive(Clone)]
struct Asked {
    change: Change,
    queue: String,
    /// The document as it was listed.
    job: Job,
}

struct Done {
    message: String,
    note: Option<&'static str>,
}

/// Read the document again and change it. The list on the screen can be
/// old, and by now the document may be gone or be printing.
fn carry_out(queues: &dyn Queues, asked: &Asked) -> Result<Done, String> {
    let Asked { change, queue, job } = asked;
    // The messages can end up in the Activity log and in a support report,
    // so they do not say what the document is called.
    let name = format!("Document {} in {queue}", job.id);
    let now = queues.documents(queue)?;
    let now = now
        .iter()
        .find(|now| same_document(now, job))
        .ok_or_else(|| format!("{name} is gone already. Nothing was changed."))?;
    if !Change::offered(now).contains(change) {
        let state = now.describe(false);
        return Err(format!(
            "{name} is {state} by now, so it was not changed. Look at the list again."
        ));
    }
    // The document is gone afterwards.
    let note = now.cancel_note().filter(|_| *change == Change::Cancel);
    queues.change(queue, job.id, *change)?;
    Ok(Done {
        message: format!("{name} {}", change.done()),
        note,
    })
}

/// Asks before a document is changed, changes it and reports the result.
#[derive(Default)]
pub(crate) struct Changes {
    asked: Option<Asked>,
    worker: Worker<Done>,
    /// What to do after the last cancelled document, until it is dismissed.
    note: Option<&'static str>,
}

impl Changes {
    /// Ask whether to change `job` of `queue`.
    pub(crate) fn ask(&mut self, change: Change, queue: &str, job: &Job) {
        self.asked = Some(Asked {
            change,
            queue: queue.into(),
            job: job.clone(),
        });
    }

    /// True while a change is being made.
    pub(crate) fn busy(&self) -> bool {
        self.worker.is_running()
    }

    /// Draw the question and the note about the last change, and carry out
    /// what was confirmed. Returns true when the documents have to be read
    /// again.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        env: &PageEnv,
        queues: &Arc<dyn Queues>,
        actions: &mut Vec<PageAction>,
    ) -> bool {
        if let Some(note) = self.note {
            ui.colored_label(ui.visuals().warn_fg_color, note);
            if ui.button("Done").clicked() {
                self.note = None;
            }
            ui.add_space(6.0);
        }
        match self.question(ui.ctx()) {
            Some(true) => {
                if let Some(asked) = self.asked.take() {
                    let queues = queues.clone();
                    self.worker.start(ui.ctx(), env.synchronous, move || {
                        carry_out(queues.as_ref(), &asked)
                    });
                }
            }
            Some(false) => self.asked = None,
            None => {}
        }
        match self.worker.poll() {
            None => return false,
            Some(Ok(done)) => {
                if done.note.is_some() {
                    self.note = done.note;
                }
                actions.push(PageAction::Toast {
                    message: done.message,
                    ok: true,
                });
            }
            Some(Err(e)) => actions.push(PageAction::Error(e)),
        }
        true
    }

    /// The dialog. `Some` holds the answer.
    fn question(&self, ctx: &egui::Context) -> Option<bool> {
        let asked = self.asked.as_ref()?;
        let mut answer = None;
        let response = egui::Modal::new(egui::Id::unique("document change")).show(ctx, |ui| {
            ui.set_max_width((ctx.content_rect().width() - 40.0).clamp(120.0, 440.0));
            ui.heading(asked.change.question(&asked.job));
            ui.add_space(4.0);
            ui.label(RichText::new(title(&asked.job)).strong());
            let user = match asked.job.user.as_str() {
                "" => String::new(),
                user => format!(" from {user}"),
            };
            ui.label(format!(
                "Document {}{user} in the queue {}.",
                asked.job.id, asked.queue
            ));
            ui.label(asked.change.consequence());
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                // Not "Cancel", which would have two meanings here.
                if ui.button(asked.change.button(&asked.job)).clicked() {
                    answer = Some(true);
                }
                if ui.button("Go back").clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && response.should_close() {
            answer = Some(false);
        }
        answer
    }
}

// ---------------------------------------------------------------------------
// The page
// ---------------------------------------------------------------------------

/// The page "Waiting documents".
#[derive(Default)]
pub(crate) struct Documents {
    /// Set at the first drawing. The tests put their own here.
    queues: Option<Arc<dyn Queues>>,
    visits: Visits,
    /// The printer the list is about. The outer `None` means that the page
    /// was not shown yet.
    printer: Option<Option<UsbPrinter>>,
    reader: Worker<Facts>,
    facts: Option<Facts>,
    read_at: Option<Instant>,
    changes: Changes,
}

impl Documents {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        let mut actions = Vec::new();
        let queues = self.queues.get_or_insert_with(|| queues(env.demo)).clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.heading("Waiting documents");
                ui.label(match env.printer {
                    Some(_) => format!(
                        "What programs sent to {} through Windows and what has not left the \
                         queue yet.",
                        env.printer_name
                    ),
                    None => "No printer is selected. This is what waits in the queues of all \
                             Rongta printers."
                        .to_string(),
                });
                let refresh = ui
                    .horizontal_wrapped(|ui| {
                        let clicked = ui.button("Read again").clicked();
                        // The regular reading would make it flicker.
                        if self.facts.is_none() || self.changes.busy() {
                            ui.spinner();
                        }
                        clicked
                    })
                    .inner;
                let changed = self.changes.show(ui, env, &queues, &mut actions);
                self.read(ui.ctx(), env, &queues, refresh || changed);
                if let Some(result) = self.reader.poll() {
                    self.read_at = Some(Instant::now());
                    match result {
                        Ok(facts) => self.facts = Some(facts),
                        Err(e) => {
                            actions.push(PageAction::Error(format!(
                                "The waiting documents could not be read: {e}"
                            )));
                        }
                    }
                }
                ui.separator();
                self.list(ui);
            });
        actions
    }

    /// Start to read the list when it is time.
    fn read(&mut self, ctx: &egui::Context, env: &PageEnv, queues: &Arc<dyn Queues>, now: bool) {
        let opened = self.visits.opened(ctx);
        let printer = env.printer.cloned();
        let other = self.printer.as_ref() != Some(&printer);
        let due =
            !self.reader.is_running() && self.read_at.is_none_or(|at| at.elapsed() >= READ_AGAIN);
        ctx.request_repaint_after(READ_AGAIN);
        if other {
            // Never show the documents of another printer.
            self.facts = None;
            self.printer = Some(printer.clone());
        }
        if now || opened || other || due {
            let queues = queues.clone();
            self.reader.start(ctx, env.synchronous, move || {
                Ok(queues.facts(printer.as_ref(), "", StatusFact::NotAsked))
            });
        }
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let Some(facts) = &self.facts else {
            ui.label("Reading the Windows print queues...");
            return;
        };
        if facts.network {
            ui.label(
                "This printer is connected over the network, and Wrongta cannot tell which \
                 Windows queue belongs to it. To see its documents, open the printer in Windows \
                 Settings and choose \"Open print queue\".",
            );
            return;
        }
        let queues = facts.queues.as_deref().unwrap_or_default();
        if queues.is_empty() {
            let reasons = [
                "spooler-stopped",
                "spooler-changing",
                "no-usb-port",
                "no-queue",
                "queues-unreadable",
            ];
            let advice = diagnose::diagnose(facts);
            let reason = advice.iter().find(|advice| reasons.contains(&advice.code));
            if let Some(reason) = reason {
                let colour = match reason.severity {
                    Severity::Problem => ui.visuals().error_fg_color,
                    _ => ui.visuals().warn_fg_color,
                };
                ui.colored_label(colour, format!("{}.", reason.title));
                ui.label(&reason.explanation);
                ui.label(&reason.action);
            } else if let Err(e) = &facts.queues {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "The Windows print queues could not be read.",
                );
                ui.label(e);
            } else {
                ui.label("Windows has no queue with a Rongta driver.");
            }
            return;
        }
        for entry in queues {
            queue_ui(ui, entry, facts.now, &mut self.changes);
            ui.add_space(8.0);
        }
        ui.label(
            RichText::new(
                "The list is read again every few seconds. A document that is printing can only \
                 be cancelled. You can change your own documents. Those of other users need an \
                 administrator.",
            )
            .weak(),
        );
    }
}

/// One queue with its documents.
fn queue_ui(ui: &mut egui::Ui, entry: &QueueFacts, now: i64, changes: &mut Changes) {
    let queue = &entry.queue;
    ui.label(RichText::new(&queue.name).strong());
    let warn = ui.visuals().warn_fg_color;
    if queue.is_paused() {
        ui.colored_label(
            warn,
            "This queue is paused. Nothing prints until you open it in Windows Settings and \
             choose Resume.",
        );
    }
    if queue.is_offline() {
        ui.colored_label(
            warn,
            "Windows has set this queue to work offline. Nothing prints until you open it in \
             Windows Settings and turn off \"Use Printer Offline\".",
        );
    }
    let jobs = match &entry.jobs {
        Ok(jobs) => jobs,
        Err(e) => {
            ui.colored_label(warn, "The documents could not be read.");
            ui.label(e);
            return;
        }
    };
    if jobs.is_empty() {
        ui.label("No documents are waiting.");
    }
    let stuck = diagnose::stuck_documents(queue, jobs, now, &Limits::default());
    for job in jobs.iter().take(MAX_SHOWN) {
        let stuck = stuck.iter().any(|stuck| stuck.id == job.id);
        ui.push_id((&queue.name, job.id), |ui| {
            document_ui(ui, queue, job, now, stuck, changes);
        });
    }
    if jobs.len() > MAX_SHOWN {
        ui.label(format!(
            "{} more documents are behind these.",
            jobs.len() - MAX_SHOWN
        ));
    }
}

fn document_ui(
    ui: &mut egui::Ui,
    queue: &Queue,
    job: &Job,
    now: i64,
    stuck: bool,
    changes: &mut Changes,
) {
    ui.group(|ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(title(job)).strong());
        ui.label(format!("State: {}", job.describe(queue.is_paused())));
        if let Some(text) = &job.status_text {
            ui.label(format!("Windows shows: {text}"));
        }
        if stuck {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "It should have been printed by now. Check the printer's paper, cover and power. \
                 If it does not go on, cancel it.",
            );
        }
        ui.label(RichText::new(details(job, now)).weak());
        let offered = Change::offered(job);
        if !offered.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for &change in offered {
                    let button = egui::Button::new(change.button(job));
                    if ui.add_enabled(!changes.busy(), button).clicked() {
                        changes.ask(change, &queue.name, job);
                    }
                }
            });
        }
    });
}

/// "Sent 3 minutes ago by anna, page 1 of 3, document 12".
fn details(job: &Job, now: i64) -> String {
    let mut parts = Vec::new();
    let user = match job.user.as_str() {
        "" => String::new(),
        user => format!(" by {user}"),
    };
    match job.age(now) {
        Some(age) => parts.push(format!("Sent {} ago{user}", diagnose::span(age))),
        None => parts.push(format!("Sent at an unknown time{user}")),
    }
    if job.pages > 0 {
        parts.push(format!(
            "{} of {} pages printed",
            job.pages_printed, job.pages
        ));
    }
    parts.push(format!("document {}", job.id));
    parts.join(", ")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pages::testing::{click, env, show, Shown};
    use rongta_settings::PrinterSettings;

    const PAUSED: u32 = 0x1;
    const DELETING: u32 = 0x4;
    const PRINTING: u32 = 0x10;
    const PAPEROUT: u32 = 0x40;
    const PRINTED: u32 = 0x80;
    pub(crate) const PAGE: egui::Vec2 = egui::vec2(620.0, 1400.0);
    /// The same width when the text is shown at 200 %.
    pub(crate) const NARROW: egui::Vec2 = egui::vec2(310.0, 3000.0);

    pub(crate) fn printer() -> UsbPrinter {
        let mut printer = rongta_app::sim::demo_printers().remove(0);
        printer.usb_port = Some("USB001".into());
        printer
    }

    /// A printer whose queue "Till" holds documents with these states, sent
    /// ten minutes ago.
    pub(crate) fn spooler(states: &[u32]) -> Arc<Simulated> {
        let simulated = Simulated::demo();
        {
            let mut facts = simulated.lock();
            facts.now = 1_000_000;
            let entry = &mut facts.queues.as_mut().unwrap()[0];
            entry.queue.name = "Till".into();
            entry.queue.jobs = states.len() as u32;
            let job = |(&status, id): (&u32, u32)| Job {
                id,
                document: format!("Receipt {id}"),
                user: "anna".into(),
                submitted: Some(1_000_000 - 600),
                position: id,
                pages: 3,
                pages_printed: 1,
                status,
                status_text: None,
            };
            entry.jobs = Ok(states.iter().zip(1..).map(job).collect());
            facts.default_printer = Some("Till".into());
        }
        Arc::new(simulated)
    }

    fn page(spooler: &Arc<Simulated>) -> Documents {
        Documents {
            queues: Some(spooler.clone()),
            ..Documents::default()
        }
    }

    struct Bench {
        ctx: egui::Context,
        page: Documents,
        printer: UsbPrinter,
        settings: PrinterSettings,
    }

    impl Bench {
        fn new(spooler: &Arc<Simulated>) -> Self {
            Bench {
                ctx: egui::Context::default(),
                page: page(spooler),
                printer: printer(),
                settings: PrinterSettings::default(),
            }
        }

        /// The page once a dialog has found its place.
        fn draw(&mut self, size: egui::Vec2) -> Shown {
            let env = env(Some(&self.printer), &self.settings);
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env));
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env))
        }

        fn click(&mut self, label: &str) -> Shown {
            let env = env(Some(&self.printer), &self.settings);
            click(&self.ctx, PAGE, label, |ui| self.page.show(ui, &env))
        }
    }

    /// Change the first document as another program would.
    pub(crate) fn edit(spooler: &Simulated, change: impl FnOnce(&mut Job)) {
        let mut facts = spooler.lock();
        change(&mut facts.queues.as_mut().unwrap()[0].jobs.as_mut().unwrap()[0]);
    }

    fn ids(spooler: &Simulated) -> Vec<u32> {
        let jobs = spooler.documents("Till").unwrap();
        jobs.iter().map(|job| job.id).collect()
    }

    #[test]
    fn documents_are_listed_with_age_state_and_user() {
        let mut bench = Bench::new(&spooler(&[PRINTING | PAPEROUT, 0]));
        let shown = bench.draw(PAGE);
        assert!(shown.has("Kitchen"));
        assert!(shown.has("Receipt 1"));
        assert!(shown.has("State: printing, the printer is out of paper"));
        assert!(shown.has("Sent 10 minutes ago by anna, 1 of 3 pages printed, document 1"));
        assert!(shown.has("It should have been printed by now"));
        assert!(shown.has("State: waiting"));
        assert!(shown.actions.is_empty());
    }

    #[test]
    fn a_document_is_cancelled_only_after_the_question() {
        let spooler = spooler(&[PRINTING, 0]);
        let mut bench = Bench::new(&spooler);
        let shown = bench.click("Cancel document");
        assert!(shown.actions.is_empty());
        assert!(bench
            .draw(PAGE)
            .has("Document 1 from anna in the queue Till."));
        bench.click("Go back");
        assert!(!bench.draw(PAGE).has("Go back"));
        assert_eq!(ids(&spooler), [1, 2]);

        bench.click("Cancel document");
        let asked = bench.page.changes.asked.clone().unwrap();
        assert_eq!((asked.change, asked.job.id), (Change::Cancel, 1));
        // The button of the dialog is drawn last.
        let shown = bench.confirm();
        assert_eq!(
            shown.actions,
            [PageAction::Toast {
                message: "Document 1 in Till was removed".into(),
                ok: true
            }]
        );
        assert_eq!(ids(&spooler), [2]);
        // The printer may wait for the rest of an image. The list is new.
        let shown = bench.draw(PAGE);
        assert!(shown.has("Switch the printer off and on"));
        assert!(!shown.has("State: printing"));
        bench.click("Done");
        assert!(!bench.draw(PAGE).has("Switch the printer off and on"));
    }

    impl Bench {
        /// Press the first button of the dialog.
        fn confirm(&mut self) -> Shown {
            let texts = self.draw(PAGE).texts;
            let back = texts
                .iter()
                .position(|(text, _)| text == "Go back")
                .unwrap();
            let pos = texts[back - 1].1.center();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let env = env(Some(&self.printer), &self.settings);
            let down = vec![egui::Event::PointerMoved(pos), button(true)];
            show(&self.ctx, PAGE, down, |ui| self.page.show(ui, &env));
            let up = vec![button(false)];
            show(&self.ctx, PAGE, up, |ui| self.page.show(ui, &env))
        }
    }

    #[test]
    fn documents_can_be_paused_resumed_and_printed_again() {
        let spooler = spooler(&[0]);
        let mut bench = Bench::new(&spooler);
        let state = |spooler: &Simulated| spooler.documents("Till").unwrap()[0].status;
        bench.click("Pause");
        bench.confirm();
        assert_eq!(state(&spooler), PAUSED);
        assert!(bench.draw(PAGE).has("State: paused"));
        bench.click("Resume");
        bench.confirm();
        assert_eq!(state(&spooler), 0);
        edit(&spooler, |job| job.status = PRINTED);
        bench.click("Read again");
        assert!(bench.draw(PAGE).has("State: finished"));
        assert!(bench.draw(PAGE).has("Remove document"));
        bench.click("Print again");
        bench.confirm();
        assert_eq!(state(&spooler), 0);
    }

    #[test]
    fn a_document_that_changed_since_it_was_listed_is_left_alone() {
        let queue = spooler(&[0]);
        let mut bench = Bench::new(&queue);
        bench.click("Pause");
        // It starts to print while the question is open.
        edit(&queue, |job| job.status = PRINTING);
        let shown = bench.confirm();
        assert!(
            matches!(&shown.actions[..], [PageAction::Error(e)] if e.contains("is printing by now")),
            "{:?}",
            shown.actions
        );
        assert_eq!(queue.documents("Till").unwrap()[0].status, PRINTING);

        // Another document got the number after a restart of Windows.
        let queue = spooler(&[0]);
        let mut bench = Bench::new(&queue);
        bench.click("Cancel document");
        edit(&queue, |job| job.submitted = Some(1_000_000));
        let shown = bench.confirm();
        assert!(
            matches!(&shown.actions[..], [PageAction::Error(e)] if e.contains("Document 1 in Till is gone already")),
            "{:?}",
            shown.actions
        );
        assert_eq!(ids(&queue), [1]);
    }

    #[test]
    fn only_changes_that_make_sense_are_offered() {
        let offered = |status| {
            Change::offered(&Job {
                status,
                ..Job::default()
            })
        };
        assert_eq!(offered(PRINTING), [Change::Cancel]);
        assert_eq!(offered(PAUSED), [Change::Resume, Change::Cancel]);
        assert_eq!(offered(0), [Change::Cancel, Change::Pause]);
        assert!(offered(DELETING).is_empty());
        assert!(offered(PRINTING | DELETING).is_empty());
        // A paused queue does not make its documents resumable.
        let queue = spooler(&[0]);
        queue.lock().queues.as_mut().unwrap()[0].queue.status = 1;
        let shown = Bench::new(&queue).draw(PAGE);
        assert!(shown.has("This queue is paused"));
        assert!(shown.has_whole("Pause") && !shown.has_whole("Resume"));
    }

    #[test]
    fn a_page_without_documents_says_why() {
        let queue = spooler(&[]);
        assert!(Bench::new(&queue)
            .draw(PAGE)
            .has("No documents are waiting."));
        queue.lock().queues = Ok(Vec::new());
        assert!(Bench::new(&queue)
            .draw(PAGE)
            .has("The printer is not set up in Windows."));
        queue.lock().queues = Err("access denied".into());
        assert!(Bench::new(&queue).draw(PAGE).has("access denied"));
        queue.lock().spooler = diagnose::Spooler::Stopped;
        assert!(Bench::new(&queue)
            .draw(PAGE)
            .has("Print Spooler is not running"));
        queue.lock().network = true;
        assert!(Bench::new(&queue).draw(PAGE).has("over the network"));
    }

    #[test]
    fn another_printer_never_shows_the_old_list() {
        let queue = spooler(&[0]);
        let mut bench = Bench::new(&queue);
        assert!(bench.draw(PAGE).has("Receipt 1"));
        queue.lock().queues = Ok(Vec::new());
        // Still the same printer: the list is read again only after a while.
        assert!(bench.draw(PAGE).has("Receipt 1"));
        bench.printer = rongta_app::sim::demo_printers().remove(1);
        assert!(!bench.draw(PAGE).has("Receipt 1"));
        // Without a printer, the documents of a missing one can be cancelled.
        let queue = spooler(&[0]);
        let mut page = page(&queue);
        let settings = PrinterSettings::default();
        let env = env(None, &settings);
        let ctx = egui::Context::default();
        let shown = show(&ctx, PAGE, Vec::new(), |ui| page.show(ui, &env));
        assert!(shown.has("No printer is selected"));
        assert!(shown.has("Cancel document"));
    }

    #[test]
    fn the_page_fits_a_narrow_window() {
        let spooler = spooler(&[PRINTING | PAPEROUT, PAUSED, 0x2 | PAPEROUT]);
        {
            let mut facts = spooler.lock();
            let entry = &mut facts.queues.as_mut().unwrap()[0];
            entry.queue.status = 1;
            entry.jobs.as_mut().unwrap()[1].document = "a_very_long_name_without_spaces".repeat(8);
        }
        for size in [PAGE, NARROW] {
            let mut bench = Bench::new(&spooler);
            let shown = bench.draw(size);
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
            for label in [
                "Cancel document",
                "Pause",
                "Resume",
                "Print again",
                "Read again",
            ] {
                assert!(shown.has_whole(label), "{label} at {size}");
            }
            let env = env(Some(&bench.printer), &bench.settings);
            let page = &mut bench.page;
            click(&bench.ctx, size, "Print again", |ui| page.show(ui, &env));
            let shown = bench.draw(size);
            assert!(shown.has("Go back"));
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
        }
    }

    #[test]
    fn the_demo_never_touches_real_documents() {
        let mut page = Documents::default();
        let (printer, settings) = (printer(), PrinterSettings::default());
        let mut env = env(Some(&printer), &settings);
        env.demo = true;
        let ctx = egui::Context::default();
        let shown = show(&ctx, PAGE, Vec::new(), |ui| page.show(ui, &env));
        assert!(shown.has("Demo receipts"));
        assert!(shown.has("Receipt 1041"));
    }
}
