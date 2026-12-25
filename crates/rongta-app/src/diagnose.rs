//! Finds out why a printer does not print.
//!
//! [`diagnose`] is a pure function from [`Facts`] to a list of [`Advice`]
//! in plain words, the most likely cause first. [`gather`] collects the
//! facts from Windows. It only reads, changes no setting and sends nothing
//! to the printer. The caller decides whether to ask the printer itself
//! (see [`read_status`]).
//!
//! The advice never claims a cause that nobody reported. When an RP332 ran
//! out of paper, Windows showed the document as printing for minutes and
//! reported no fault, and Wrongta must not query the printer in that state.
//! A document that takes too long is therefore reported as such, with the
//! things to check. Causes reported by the printer follow the ESC/POS
//! specification. On an RP332, only "online", "offline, paper out" and
//! "offline" with the cover open were compared with the real state.
//!
//! No text contains the name of a document or a user.

use std::time::Duration;

use rongta_escpos::StatusReport;
use rongta_usb::UsbPrinter;

use crate::jobs::{self, Job, JobState, Queue};
use crate::{App, Backend};

/// Whether the printer is connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presence {
    Found,
    Missing,
    /// The list of printers could not be read, with the reason.
    Unknown(String),
}

/// State of the Windows Print Spooler service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spooler {
    Running,
    Stopped,
    /// Starting, stopping or paused.
    Changing,
    /// It could not be read, or this is not Windows.
    Unknown,
}

/// What the printer itself said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusFact {
    NotAsked,
    Answered(StatusReport),
    /// The request was sent and there was no valid answer.
    NoAnswer(String),
    /// The request was not sent, because Windows is printing, another
    /// program uses the printer or it could not be opened.
    Refused(String),
}

/// One queue of the printer and its documents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueFacts {
    pub queue: Queue,
    pub jobs: Result<Vec<Job>, String>,
}

/// Everything [`diagnose`] looks at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    /// Name of the printer ([`UsbPrinter::port_name`]). It also tells a
    /// Windows queue ([`raw_queue`](crate::raw_queue)) from a printer.
    pub printer: String,
    pub presence: Presence,
    /// A network printer has no USB port and no queue that can be matched.
    pub network: bool,
    /// The Windows port of the printer (`USB001`).
    pub usb_port: Option<String>,
    /// Another connected printer has the same serial number.
    pub serial_conflict: bool,
    /// The USB IDs of connected printers that Wrongta knows but may not use
    /// yet ([`rongta_usb::not_allowed_printers`]).
    pub blocked_usb_ids: Vec<(u16, u16)>,
    pub spooler: Spooler,
    /// The queues on the printer's port, or the queue that stands for it.
    pub queues: Result<Vec<QueueFacts>, String>,
    /// The current user's default printer.
    pub default_printer: Option<String>,
    pub status: StatusFact,
    pub elevated: Option<bool>,
    /// When the facts were read, in seconds since 1970 UTC.
    pub now: i64,
}

impl Facts {
    /// A simulated printer on a PC where everything is fine, with one empty
    /// queue called `queue`. The facts of this PC say nothing about it.
    pub fn simulated(printer: &str, queue: &str) -> Self {
        let port = "USB001".to_string();
        Facts {
            printer: printer.into(),
            presence: Presence::Found,
            network: false,
            usb_port: Some(port.clone()),
            serial_conflict: false,
            blocked_usb_ids: Vec::new(),
            spooler: Spooler::Running,
            queues: Ok(vec![QueueFacts {
                queue: Queue {
                    name: queue.into(),
                    driver: "Rongta Receipt 80mm".into(),
                    ports: vec![port],
                    ..Queue::default()
                },
                jobs: Ok(Vec::new()),
            }]),
            default_printer: None,
            status: StatusFact::NotAsked,
            elevated: None,
            now: jobs::now(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Good to know. Does not keep the printer from printing.
    Info,
    /// Can cause trouble soon or under some conditions.
    Warning,
    /// Keeps the printer from printing.
    Problem,
}

/// Something a front end can offer as a button next to an [`Advice`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    Refresh,
    QueryStatus,
    AllowUsbId(u16, u16),
    /// Install the driver and create a queue.
    AddQueue,
    CancelJob {
        queue: String,
        id: u32,
    },
    ResumeJob {
        queue: String,
        id: u32,
    },
    PrintTestPage,
}

impl Fix {
    pub fn needs_admin(&self) -> bool {
        matches!(self, Fix::AllowUsbId(..) | Fix::AddQueue)
    }
}

/// One finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Advice {
    pub severity: Severity,
    /// Stable name for scripts, for example `paper-out`.
    pub code: &'static str,
    /// What is wrong, in one short sentence.
    pub title: String,
    pub explanation: String,
    /// What to do, in one or two steps.
    pub action: String,
    pub fix: Option<Fix>,
}

/// Thresholds for [`diagnose_with`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// A document that is still active this long after it was sent to the
    /// queue counts as stuck.
    pub stuck_after: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        // A receipt takes seconds. Windows still showed a document as
        // printing 150 seconds after the paper of an RP332 ran out.
        Limits {
            stuck_after: Duration::from_secs(120),
        }
    }
}

/// [`diagnose_with`] with the default [`Limits`].
pub fn diagnose(facts: &Facts) -> Vec<Advice> {
    diagnose_with(facts, &Limits::default())
}

/// The findings for one printer, problems first and the most likely cause
/// first among equals. Without a problem or warning, the first entry says so.
pub fn diagnose_with(facts: &Facts, limits: &Limits) -> Vec<Advice> {
    let mut rules = Rules {
        facts,
        limits,
        found: Vec::new(),
    };
    rules.connection();
    rules.status();
    if !facts.network {
        rules.spooler();
        // Without a printer, documents wait for that reason alone.
        if facts.presence == Presence::Found {
            rules.queues();
        }
    }
    rules.finish()
}

struct Rules<'a> {
    facts: &'a Facts,
    limits: &'a Limits,
    found: Vec<Advice>,
}

/// A time span in words: "45 seconds", "3 minutes", "2 hours".
pub fn span(time: Duration) -> String {
    let seconds = time.as_secs();
    let (count, unit) = match seconds {
        0..=119 => (seconds, "second"),
        120..=7_199 => (seconds / 60, "minute"),
        7_200..=172_799 => (seconds / 3_600, "hour"),
        _ => (seconds / 86_400, "day"),
    };
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

const CHECK_PRINTER: &str = "Check the printer's paper, cover and power.";

impl Rules<'_> {
    fn add(
        &mut self,
        severity: Severity,
        code: &'static str,
        title: impl Into<String>,
        explanation: impl Into<String>,
        action: impl Into<String>,
        fix: Option<Fix>,
    ) {
        let mut action = action.into();
        if self.facts.elevated == Some(false) && fix.as_ref().is_some_and(Fix::needs_admin) {
            action.push_str(" This needs administrator rights.");
        }
        self.found.push(Advice {
            severity,
            code,
            title: title.into(),
            explanation: explanation.into(),
            action,
            fix,
        });
    }

    fn connection(&mut self) {
        let facts = self.facts;
        if facts.presence == Presence::Found {
            if facts.serial_conflict {
                self.add(
                    Severity::Info,
                    "shared-serial",
                    "Another connected printer has the same serial number",
                    "Wrongta tells these printers apart by their USB sockets, so the saved \
                     settings stay with the socket and not with the printer.",
                    "Keep each printer in its own USB socket.",
                    None,
                );
            }
            return;
        }
        // An allowed printer of another model does not explain a missing
        // one, but a blocked ID next to a missing printer very likely does.
        for &id in &facts.blocked_usb_ids {
            let name = rongta_usb::usb_ids::format_usb_id(id);
            self.add(
                Severity::Problem,
                "usb-id-not-allowed",
                format!("A connected printer with the USB ID {name} is not allowed yet"),
                "Wrongta uses only the RP332 by itself. Other known printers have to be allowed \
                 once by an administrator.",
                "If this is your printer, allow its USB ID.",
                Some(Fix::AllowUsbId(id.0, id.1)),
            );
        }
        match &facts.presence {
            Presence::Unknown(reason) => self.add(
                Severity::Warning,
                "printers-unreadable",
                "The connected printers could not be listed",
                reason.clone(),
                "Try again. If it keeps failing, restart Windows.",
                Some(Fix::Refresh),
            ),
            _ => self.add(
                Severity::Problem,
                "printer-missing",
                "Windows does not see the printer",
                "The printer is not connected, is switched off, or its USB cable or socket is \
                 faulty.",
                "Check that the printer is switched on and that its USB cable is firmly plugged \
                 in at both ends. Then try another USB socket or cable.",
                Some(Fix::Refresh),
            ),
        }
    }

    /// The name of the queue when that is all that is known of the printer.
    fn only_queue(&self) -> Option<&str> {
        crate::raw_queue::queue_of_port(&self.facts.printer)
    }

    fn status(&mut self) {
        if self.only_queue().is_some() {
            // Asking again would never help.
            self.add(
                Severity::Info,
                "status-not-read",
                "The printer itself cannot be asked",
                "Windows only prints through a queue, so the paper, the cover and the cutter were \
                 not checked.",
                format!("If nothing comes out of the printer: {CHECK_PRINTER}"),
                None,
            );
            return;
        }
        let report = match &self.facts.status {
            StatusFact::NotAsked if self.facts.network => {
                self.add(
                    Severity::Warning,
                    "status-not-read",
                    "The printer itself was not asked",
                    "Nothing else shows whether a network printer can be reached.",
                    "Read the printer status.",
                    Some(Fix::QueryStatus),
                );
                return;
            }
            StatusFact::NotAsked => {
                if self.facts.presence == Presence::Found {
                    self.add(
                        Severity::Info,
                        "status-not-read",
                        "The printer itself was not asked",
                        "The paper, the cover and the cutter were not checked.",
                        "Read the printer status while nothing is printing.",
                        Some(Fix::QueryStatus),
                    );
                }
                return;
            }
            StatusFact::Refused(reason)
                if self.facts.network && !reason.contains(crate::net::BUSY) =>
            {
                self.add(
                    Severity::Problem,
                    "not-reachable",
                    "The printer cannot be reached over the network",
                    reason.clone(),
                    "Check the printer's power, its network cable and the address.",
                    Some(Fix::QueryStatus),
                );
                return;
            }
            StatusFact::Refused(reason) => {
                // With documents in the queue this is normal.
                let busy = match &self.facts.queues {
                    Ok(queues) => queues.iter().any(|q| q.queue.jobs > 0),
                    Err(_) => true,
                };
                self.add(
                    if busy {
                        Severity::Info
                    } else {
                        Severity::Warning
                    },
                    "status-refused",
                    "The printer could not be asked for its status now",
                    reason.clone(),
                    format!("If nothing comes out of the printer: {CHECK_PRINTER}"),
                    Some(Fix::QueryStatus),
                );
                return;
            }
            StatusFact::NoAnswer(reason) => {
                self.add(
                    Severity::Warning,
                    "status-no-answer",
                    "The printer did not answer the status request",
                    format!("It may be switched off or still starting. Details: {reason}"),
                    "Switch the printer off and on, wait until it is ready and read the status \
                     again.",
                    Some(Fix::QueryStatus),
                );
                return;
            }
            StatusFact::Answered(report) => *report,
        };
        let before = self.found.len();
        let mut problem = |code, title: &str, action: &str| {
            self.add(
                Severity::Problem,
                code,
                title,
                "This is what the printer itself reports.",
                action,
                Some(Fix::QueryStatus),
            );
        };
        if report.offline.cover_open {
            problem(
                "cover-open",
                "The printer's cover is open",
                "Close the cover until it clicks.",
            );
        }
        if report.paper_out() {
            problem(
                "paper-out",
                "The printer is out of paper",
                "Put in a new roll and close the cover.",
            );
        }
        if report.error.cutter_error {
            problem(
                "cutter-error",
                "The paper cutter is blocked",
                "Switch the printer off, open the cover and remove paper from the cutter. Then \
                 switch it on again.",
            );
        }
        if report.error.unrecoverable {
            problem(
                "printer-fault",
                "The printer reports a fault it cannot clear",
                "Switch the printer off and on. If the fault returns, the printer needs service.",
            );
        } else if report.error.auto_recoverable {
            problem(
                "printer-paused",
                "The printer has paused itself",
                "Wait a few minutes. Printers do this when the print head is too hot, and go on \
                 by themselves.",
            );
        }
        let explained = self.found.len() > before;
        let unexplained_error =
            report.error.recoverable || report.offline.error || report.printer.waiting_recovery;
        if !explained && (unexplained_error || !report.printer.online) {
            let (title, action) = if report.offline.feeding_by_button || report.printer.feed_button
            {
                (
                    "The printer is feeding paper",
                    "Release the feed button and read the status again.",
                )
            } else if unexplained_error {
                (
                    "The printer reports an error",
                    "Check the paper and the cover, then switch the printer off and on.",
                )
            } else {
                (
                    "The printer is offline",
                    "Check the paper and the cover, then switch the printer off and on.",
                )
            };
            self.add(
                Severity::Problem,
                "printer-offline",
                title,
                "The printer reports no other cause.",
                action,
                Some(Fix::QueryStatus),
            );
        }
        if report.paper.near_end && !report.paper_out() {
            self.add(
                Severity::Warning,
                "paper-near-end",
                "The paper roll is almost empty",
                "This is what the printer itself reports.",
                "Have a new roll ready.",
                None,
            );
        }
    }

    fn spooler(&mut self) {
        match self.facts.spooler {
            Spooler::Running => {}
            Spooler::Stopped => self.add(
                Severity::Problem,
                "spooler-stopped",
                "The Windows Print Spooler is not running",
                "Without this service no program can print on this computer.",
                "Restart Windows, or start the service \"Print Spooler\" in the Services app. \
                 Starting it needs administrator rights.",
                None,
            ),
            Spooler::Changing => self.add(
                Severity::Warning,
                "spooler-changing",
                "The Windows Print Spooler is starting or stopping",
                "Printing is not possible until the service runs.",
                "Wait a minute and check again. If it stays like this, restart Windows.",
                None,
            ),
            Spooler::Unknown => self.add(
                Severity::Info,
                "spooler-unknown",
                "The state of the Windows Print Spooler could not be read",
                "This check was skipped.",
                "If other printers do not print either, restart Windows.",
                None,
            ),
        }
    }

    fn queues(&mut self) {
        let facts = self.facts;
        if facts.spooler == Spooler::Stopped {
            return;
        }
        if self.only_queue().is_none() && facts.usb_port.is_none() {
            self.add(
                Severity::Problem,
                "no-usb-port",
                "Windows has not given the printer a USB port",
                "Programs print through this port. Windows assigns it when the printer is \
                 connected.",
                "Unplug the USB cable, wait a few seconds and plug it in again.",
                Some(Fix::Refresh),
            );
            return;
        }
        let queues = match &facts.queues {
            Ok(queues) => queues,
            Err(reason) => {
                self.add(
                    Severity::Warning,
                    "queues-unreadable",
                    "The Windows print queues could not be read",
                    reason.clone(),
                    "Try again. If it keeps failing, restart Windows.",
                    None,
                );
                return;
            }
        };
        if queues.is_empty() {
            if let Some(name) = self.only_queue() {
                self.add(
                    Severity::Problem,
                    "queue-missing",
                    format!("Windows has no print queue named {name}"),
                    "It was removed or has another name now.",
                    "Choose another queue, or install the driver and create a print queue.",
                    None,
                );
                return;
            }
            let port = facts.usb_port.as_deref().unwrap_or_default();
            self.add(
                Severity::Problem,
                "no-queue",
                "The printer is not set up in Windows",
                format!("No Windows printer uses the port {port}, so programs cannot print to it."),
                "Install the driver and create a print queue.",
                Some(Fix::AddQueue),
            );
            return;
        }
        for entry in queues {
            self.queue(entry);
        }
        let Some(default) = &facts.default_printer else {
            return;
        };
        let is_default = |q: &QueueFacts| q.queue.name.eq_ignore_ascii_case(default);
        if !queues.iter().any(is_default) {
            self.add(
                Severity::Info,
                "not-default",
                "Another printer is the default printer",
                format!("Programs that do not ask which printer to use print to {default}."),
                "If receipts come out of the wrong printer, choose this printer in the program \
                 or make it the default printer in Windows.",
                None,
            );
        }
    }

    fn queue(&mut self, entry: &QueueFacts) {
        let name = &entry.queue.name;
        let waiting = entry.queue.jobs > 0;
        // An empty queue in this state only becomes a problem with the next
        // document.
        let severity = if waiting {
            Severity::Problem
        } else {
            Severity::Warning
        };
        let how = "In Windows Settings, open the printer's queue";
        if entry.queue.is_paused() {
            self.add(
                severity,
                "queue-paused",
                format!("Printing is paused for {name}"),
                "Documents wait in the queue until printing is resumed.",
                format!("{how} and choose Resume."),
                None,
            );
        }
        if entry.queue.is_offline() {
            self.add(
                severity,
                "queue-offline",
                format!("Windows has set {name} to work offline"),
                "Documents wait in the queue until the printer is set online.",
                format!("{how} and turn off \"Use Printer Offline\"."),
                None,
            );
        }
        let problems = entry.queue.problems();
        if !problems.is_empty() {
            self.add(
                severity,
                "queue-fault",
                format!("Windows reports a problem with {name}"),
                format!("Windows reports: {}.", problems.join(", ")),
                CHECK_PRINTER,
                None,
            );
        }
        let jobs = match &entry.jobs {
            Ok(jobs) => jobs,
            Err(reason) => {
                self.add(
                    Severity::Warning,
                    "documents-unreadable",
                    format!("The documents in {name} could not be read"),
                    reason.clone(),
                    "Try again.",
                    None,
                );
                return;
            }
        };
        self.documents(&entry.queue, jobs);
    }

    fn documents(&mut self, queue: &Queue, jobs: &[Job]) {
        let name = &queue.name;
        let mut seen: Vec<&'static str> = Vec::new();
        for judged in judge(queue, jobs, self.facts.now, self.limits) {
            let Judged {
                index,
                job,
                state,
                age,
                code,
                ..
            } = judged;
            // The first one of a kind says enough.
            if seen.contains(&code) {
                continue;
            }
            seen.push(code);
            let id = job.id;
            let sent = age.map_or_else(String::new, |age| {
                format!(" It was sent to the queue {} ago.", span(age))
            });
            let paused = queue.is_paused();
            let waiting = jobs[index + 1..]
                .iter()
                .filter(|job| !matches!(job.state(paused), JobState::Finished | JobState::Kept));
            let behind = match waiting.count() {
                0 => String::new(),
                1 => " One more document is behind it.".to_string(),
                n => format!(" {n} more documents are behind it."),
            };
            let cancel = Some(Fix::CancelJob {
                queue: name.clone(),
                id,
            });
            match code {
                "document-fault" => {
                    let problems = job.problems().join(", ");
                    self.add(
                        Severity::Problem,
                        code,
                        format!("Document {id} in {name} has stopped"),
                        format!("Windows reports: {problems}.{sent}{behind}"),
                        format!("{CHECK_PRINTER} If it does not go on, cancel the document."),
                        cancel,
                    );
                }
                "document-stuck" if job.is_being_cancelled() => self.add(
                    Severity::Problem,
                    code,
                    format!("Document {id} in {name} could not be removed yet"),
                    format!("Windows still shows it as being cancelled.{sent}{behind}"),
                    "Switch the printer off and on. If the document stays, restart Windows.",
                    None,
                ),
                "document-stuck" => self.add(
                    Severity::Problem,
                    code,
                    format!("Document {id} in {name} may be stuck"),
                    format!(
                        "Windows still shows it as {}.{sent}{behind} Windows does not always \
                         report a problem such as missing paper.",
                        state.words()
                    ),
                    format!("{CHECK_PRINTER} If it does not go on, cancel the document."),
                    cancel,
                ),
                "document-not-starting" => self.add(
                    Severity::Problem,
                    code,
                    format!("Document {id} in {name} does not start to print"),
                    format!("Nothing in front of it is printing.{sent}{behind}"),
                    "Switch the printer off and on. If the document still waits, cancel it and \
                     print it again, or restart Windows.",
                    cancel,
                ),
                "document-kept" => self.add(
                    Severity::Warning,
                    code,
                    format!("Document {id} stays in {name}"),
                    format!(
                        "Windows does not say whether it was printed.{sent} Wrongta sends no \
                         commands to the printer while it is there."
                    ),
                    "If it was printed, remove it from the queue.",
                    cancel,
                ),
                "document-paused" => self.add(
                    Severity::Warning,
                    code,
                    format!("Document {id} in {name} is paused"),
                    format!("It prints only after it is resumed.{sent}"),
                    "Resume the document, or cancel it if nobody needs it.",
                    Some(Fix::ResumeJob {
                        queue: name.clone(),
                        id,
                    }),
                ),
                _ => self.add(
                    Severity::Info,
                    code,
                    format!("{name} keeps printed documents"),
                    "Finished documents stay in the queue. They do not keep others from printing.",
                    "If you do not want this, turn off \"Keep printed documents\" in the \
                     printer's properties.",
                    None,
                ),
            }
        }
    }

    fn finish(mut self) -> Vec<Advice> {
        // Stable, so the order of the rules decides among equals.
        self.found
            .sort_by_key(|advice| std::cmp::Reverse(advice.severity));
        if self
            .found
            .iter()
            .all(|advice| advice.severity == Severity::Info)
        {
            self.found.insert(
                0,
                Advice {
                    severity: Severity::Info,
                    code: "ok",
                    title: "No problem found".into(),
                    explanation: "Nothing that was checked keeps the printer from printing.".into(),
                    action: "Print a test page. If it comes out, look for the problem in the \
                             program you print from."
                        .into(),
                    fix: Some(Fix::PrintTestPage),
                },
            );
        }
        self.found
    }
}

/// A document that gives a finding.
struct Judged<'a> {
    index: usize,
    job: &'a Job,
    state: JobState,
    age: Option<Duration>,
    /// In the queue for at least [`Limits::stuck_after`].
    old: bool,
    code: &'static str,
}

fn judge<'a>(queue: &Queue, jobs: &'a [Job], now: i64, limits: &Limits) -> Vec<Judged<'a>> {
    let held = queue.is_paused() || queue.is_offline();
    let mut blocked = false;
    let mut found = Vec::new();
    for (index, job) in jobs.iter().enumerate() {
        let state = job.state(queue.is_paused());
        let age = job.age(now);
        let old = age.is_some_and(|age| age >= limits.stuck_after);
        if let Some(code) = document_code(state, job, old, held, blocked) {
            found.push(Judged {
                index,
                job,
                state,
                age,
                old,
                code,
            });
        }
        blocked |= !matches!(
            state,
            JobState::Finished | JobState::Paused | JobState::Kept
        );
    }
    found
}

/// The documents of a queue that should have been printed long ago and hold
/// up the queue, judged by their age. Documents that only wait behind them
/// are not counted.
pub fn stuck_documents<'a>(
    queue: &Queue,
    jobs: &'a [Job],
    now: i64,
    limits: &Limits,
) -> Vec<&'a Job> {
    judge(queue, jobs, now, limits)
        .into_iter()
        .filter(|judged| {
            judged.old
                && matches!(
                    judged.code,
                    "document-fault" | "document-stuck" | "document-not-starting"
                )
        })
        .map(|judged| judged.job)
        .collect()
}

/// Which finding a document gives, if any. `held` is true when the queue
/// itself is paused or offline, `blocked` when a document in front of this
/// one has not finished.
fn document_code(
    state: JobState,
    job: &Job,
    old: bool,
    held: bool,
    blocked: bool,
) -> Option<&'static str> {
    match state {
        JobState::Finished => Some("documents-finished"),
        JobState::Stopped => Some("document-fault"),
        JobState::Printing if !job.problems().is_empty() => Some("document-fault"),
        JobState::Waiting => (old && !held && !blocked).then_some("document-not-starting"),
        // In a paused queue every document counts as paused.
        JobState::Paused => (job.status & jobs::PAUSED != 0).then_some("document-paused"),
        JobState::Kept => old.then_some("document-kept"),
        JobState::Printing
        | JobState::Spooling
        | JobState::Restarting
        | JobState::Deleting
        | JobState::Other => old.then_some("document-stuck"),
    }
}

// ---------------------------------------------------------------------------
// Collecting the facts
// ---------------------------------------------------------------------------

/// Ask the selected printer for its status. This sends the four `DLE EOT`
/// requests under the usual rules: never while Windows is printing.
pub fn read_status(app: &mut App, backend: &mut dyn Backend) -> StatusFact {
    app.status_raw = None;
    match app.query_status(backend) {
        Ok(report) => StatusFact::Answered(report),
        // The raw answers are stored once the printer was opened.
        Err(e) if app.status_raw.is_some() => StatusFact::NoAnswer(e),
        Err(e) => StatusFact::Refused(e),
    }
}

/// The facts about a connected printer. Refresh the list of printers first,
/// because `printer` is taken as connected. `status` comes from
/// [`read_status`], or is [`StatusFact::NotAsked`].
pub fn gather(printer: &UsbPrinter, status: StatusFact) -> Facts {
    let network = crate::net::is_network_printer(printer);
    let queues = if network {
        Ok(Vec::new())
    } else {
        queue_facts(|queue| prints_to(queue, printer))
    };
    Facts {
        printer: printer.port_name.clone(),
        presence: Presence::Found,
        network,
        usb_port: printer.usb_port.clone(),
        serial_conflict: printer.serial_conflict,
        blocked_usb_ids: blocked_usb_ids(),
        spooler: spooler_state(),
        queues,
        default_printer: jobs::default_printer(),
        status,
        elevated: elevated(),
        now: jobs::now(),
    }
}

/// The facts when no printer was found, or when the one called `name` is
/// gone. `queues` holds every queue with a Rongta driver, because nothing
/// tells which one belongs to the missing printer.
pub fn gather_missing(name: &str) -> Facts {
    Facts {
        printer: name.to_string(),
        presence: Presence::Missing,
        network: false,
        usb_port: None,
        serial_conflict: false,
        blocked_usb_ids: blocked_usb_ids(),
        spooler: spooler_state(),
        queues: queue_facts(|queue| queue.driver.to_ascii_lowercase().contains("rongta")),
        default_printer: jobs::default_printer(),
        status: StatusFact::NotAsked,
        elevated: elevated(),
        now: jobs::now(),
    }
}

/// Whether documents in `queue` come out of `printer`.
pub(crate) fn prints_to(queue: &Queue, printer: &UsbPrinter) -> bool {
    match crate::raw_queue::queue_name(printer) {
        Some(name) => queue.name.eq_ignore_ascii_case(name),
        None => printer
            .usb_port
            .as_deref()
            .is_some_and(|port| queue.uses_port(port)),
    }
}

/// Empty as well when Windows does not say, since this is only a hint.
fn blocked_usb_ids() -> Vec<(u16, u16)> {
    let printers = rongta_usb::not_allowed_printers().unwrap_or_default();
    distinct(printers.iter().map(|p| (p.vid, p.pid)))
}

/// Several printers of one model need only one hint.
fn distinct(ids: impl Iterator<Item = (u16, u16)>) -> Vec<(u16, u16)> {
    let mut ids: Vec<_> = ids.collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub(crate) fn queue_facts(wanted: impl Fn(&Queue) -> bool) -> Result<Vec<QueueFacts>, String> {
    Ok(jobs::queues()?
        .into_iter()
        .filter(wanted)
        .map(|queue| QueueFacts {
            // An empty queue needs no second look.
            jobs: if queue.jobs == 0 {
                Ok(Vec::new())
            } else {
                jobs::list(&queue.name)
            },
            queue,
        })
        .collect())
}

#[cfg(windows)]
fn spooler_state() -> Spooler {
    // SERVICE_STATUS.dwCurrentState values from winsvc.h.
    match crate::spooler::service_state() {
        Some(1) => Spooler::Stopped,
        Some(4) => Spooler::Running,
        Some(_) => Spooler::Changing,
        None => Spooler::Unknown,
    }
}

#[cfg(not(windows))]
fn spooler_state() -> Spooler {
    Spooler::Unknown
}

/// Whether this process has administrator rights.
pub fn elevated() -> Option<bool> {
    #[cfg(windows)]
    {
        crate::elevate::is_elevated().ok()
    }
    #[cfg(not(windows))]
    None
}

/// A connected, idle printer with one queue, for the tests of the modules
/// that work on [`Facts`].
#[cfg(test)]
pub(crate) fn healthy() -> Facts {
    Facts {
        default_printer: Some("Till".into()),
        status: StatusFact::Answered(online()),
        elevated: Some(true),
        now: 1_000_000,
        ..Facts::simulated("RongtaUSB PORT:SN-DEMO0001", "Till")
    }
}

#[cfg(test)]
pub(crate) fn online() -> StatusReport {
    let mut report = StatusReport::default();
    report.printer.online = true;
    report
}

/// Put documents with the given (status flags, age in seconds) in the queue
/// of [`healthy`]. Their IDs count up from 1.
#[cfg(test)]
pub(crate) fn with_documents(facts: &mut Facts, documents: &[(u32, i64)]) {
    let entry = &mut facts.queues.as_mut().unwrap()[0];
    entry.queue.jobs = documents.len() as u32;
    entry.jobs = Ok(documents
        .iter()
        .zip(1..)
        .map(|(&(status, age), id)| Job {
            id,
            document: "private.pdf".into(),
            user: "alice".into(),
            submitted: Some(facts.now - age),
            status,
            ..Job::default()
        })
        .collect());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{BLOCKED_DEVQ, DELETING, PAPEROUT, PRINTED, PRINTING, RETAINED, SPOOLING};
    use crate::sim::{SimBackend, SimState};

    fn codes(facts: &Facts) -> Vec<&'static str> {
        diagnose(facts).iter().map(|a| a.code).collect()
    }

    fn documents(jobs: &[(u32, i64)]) -> Facts {
        let mut facts = healthy();
        with_documents(&mut facts, jobs);
        facts
    }

    #[test]
    fn a_healthy_printer_gives_one_reassuring_entry() {
        let advice = diagnose(&healthy());
        assert_eq!(advice.len(), 1);
        assert_eq!(advice[0].code, "ok");
        assert_eq!(advice[0].fix, Some(Fix::PrintTestPage));
    }

    #[test]
    fn a_missing_printer_is_the_first_thing_to_check() {
        let mut facts = healthy();
        facts.presence = Presence::Missing;
        facts.status = StatusFact::NotAsked;
        facts.usb_port = None;
        with_documents(&mut facts, &[(0, 900)]);
        // What follows from the missing printer is not listed as well.
        assert_eq!(codes(&facts), ["printer-missing"]);
        facts.blocked_usb_ids = vec![(0x0DD4, 0x0285)];
        facts.elevated = Some(false);
        let advice = diagnose(&facts);
        assert_eq!(advice[0].fix, Some(Fix::AllowUsbId(0x0DD4, 0x0285)));
        assert!(advice[0].title.contains("0DD4:0285"), "{}", advice[0].title);
        assert!(advice[0].action.ends_with("administrator rights."));
        assert_eq!(advice[1].code, "printer-missing");
        facts.presence = Presence::Unknown("access denied".into());
        assert_eq!(codes(&facts), ["usb-id-not-allowed", "printers-unreadable"]);
    }

    #[test]
    fn a_stopped_spooler_hides_the_errors_it_causes() {
        let mut facts = healthy();
        facts.spooler = Spooler::Stopped;
        facts.queues = Err("The RPC server is unavailable.".into());
        assert_eq!(codes(&facts), ["spooler-stopped"]);
        facts.spooler = Spooler::Changing;
        assert_eq!(codes(&facts), ["spooler-changing", "queues-unreadable"]);
        facts.spooler = Spooler::Unknown;
        assert_eq!(codes(&facts), ["queues-unreadable", "spooler-unknown"]);
    }

    #[test]
    fn a_printer_without_a_port_or_queue_cannot_print() {
        let mut facts = healthy();
        facts.queues = Ok(Vec::new());
        facts.elevated = Some(false);
        let advice = diagnose(&facts);
        assert_eq!(advice[0].code, "no-queue");
        assert_eq!(advice[0].fix, Some(Fix::AddQueue));
        assert!(advice[0].explanation.contains("USB001"));
        assert!(advice[0].action.contains("administrator"));
        facts.usb_port = None;
        assert_eq!(codes(&facts), ["no-usb-port"]);
    }

    #[test]
    fn a_paused_or_offline_queue_matters_more_with_documents_in_it() {
        let mut facts = healthy();
        facts.queues.as_mut().unwrap()[0].queue.status = 1;
        facts.queues.as_mut().unwrap()[0].queue.attributes = 0x400;
        assert_eq!(codes(&facts), ["queue-paused", "queue-offline"]);
        assert_eq!(diagnose(&facts)[0].severity, Severity::Warning);
        with_documents(&mut facts, &[(0, 900), (0, 900)]);
        // The waiting documents are explained by the queue.
        assert_eq!(codes(&facts), ["queue-paused", "queue-offline"]);
        assert_eq!(diagnose(&facts)[0].severity, Severity::Problem);
    }

    #[test]
    fn an_offline_queue_explains_waiting_documents() {
        let mut facts = documents(&[(0, 900)]);
        facts.queues.as_mut().unwrap()[0].queue.attributes = 0x400;
        assert_eq!(codes(&facts), ["queue-offline"]);
    }

    #[test]
    fn each_simulated_state_gives_its_advice() {
        for (state, expected) in [
            (SimState::Ok, "ok"),
            (SimState::NearEnd, "paper-near-end"),
            (SimState::PaperOut, "paper-out"),
            (SimState::CoverOpen, "cover-open"),
            (SimState::Offline, "printer-offline"),
            (SimState::CutterError, "cutter-error"),
            (SimState::Silent, "status-no-answer"),
            (SimState::Garbage, "status-no-answer"),
        ] {
            let mut backend = SimBackend::new(state);
            let mut app = App::new(std::env::temp_dir().join("wrongta-diagnose-test-unused"));
            app.refresh(&mut backend).unwrap();
            app.select(0);
            let mut facts = healthy();
            facts.status = read_status(&mut app, &mut backend);
            assert_eq!(codes(&facts), [expected], "{state}");
        }
    }

    #[test]
    fn an_unreachable_printer_was_not_asked() {
        let mut backend = SimBackend::new(SimState::Ok);
        let mut app = App::new(std::env::temp_dir().join("wrongta-diagnose-test-unused"));
        app.refresh(&mut backend).unwrap();
        app.select(0);
        // An earlier answer must not count for this one.
        read_status(&mut app, &mut backend);
        backend.sim().fail_next_open();
        let status = read_status(&mut app, &mut backend);
        assert!(matches!(status, StatusFact::Refused(_)), "{status:?}");
        let mut facts = healthy();
        facts.status = status;
        let advice = diagnose(&facts);
        assert_eq!(advice[0].code, "status-refused");
        assert_eq!(advice[0].severity, Severity::Warning);
        // While Windows prints this is normal, and no cause is claimed.
        with_documents(&mut facts, &[(PRINTING, 10)]);
        let advice = diagnose(&facts);
        assert_eq!(advice[1].code, "status-refused");
        assert_eq!(advice[1].severity, Severity::Info);
        assert!(advice[1].action.contains("paper, cover and power"));
    }

    #[test]
    fn printer_errors_without_a_cause_are_reported_once() {
        let mut report = online();
        report.printer.online = false;
        report.offline.error = true;
        report.printer.waiting_recovery = true;
        let mut facts = healthy();
        facts.status = StatusFact::Answered(report);
        assert_eq!(codes(&facts), ["printer-offline"]);
        report.error.unrecoverable = true;
        report.error.auto_recoverable = true;
        facts.status = StatusFact::Answered(report);
        assert_eq!(codes(&facts), ["printer-fault"]);
        report = online();
        report.error.auto_recoverable = true;
        facts.status = StatusFact::Answered(report);
        assert_eq!(codes(&facts), ["printer-paused"]);
        report = online();
        report.printer.online = false;
        report.offline.feeding_by_button = true;
        facts.status = StatusFact::Answered(report);
        assert!(diagnose(&facts)[0].title.contains("feeding"));
    }

    #[test]
    fn a_document_counts_as_stuck_only_after_the_limit() {
        // The measured case: paper out, PRINTING set and no fault reported.
        assert_eq!(codes(&documents(&[(PRINTING, 119), (0, 119)])), ["ok"]);
        let facts = documents(&[(PRINTING, 180), (0, 170), (0, 160)]);
        let advice = diagnose(&facts);
        assert_eq!(advice.len(), 1);
        assert_eq!(advice[0].code, "document-stuck");
        assert!(advice[0].explanation.contains("3 minutes ago"));
        assert!(advice[0]
            .explanation
            .contains("2 more documents are behind it"));
        assert_eq!(
            advice[0].fix,
            Some(Fix::CancelJob {
                queue: "Till".into(),
                id: 1
            })
        );
        let limits = Limits {
            stuck_after: Duration::from_secs(300),
        };
        assert_eq!(diagnose_with(&facts, &limits)[0].code, "ok");
    }

    #[test]
    fn a_reported_fault_does_not_wait_for_the_limit() {
        for status in [PAPEROUT, PRINTING | PAPEROUT, SPOOLING | PAPEROUT] {
            let advice = diagnose(&documents(&[(status, 1)]));
            assert_eq!(advice[0].code, "document-fault");
            assert!(advice[0].explanation.contains("out of paper"));
        }
        let advice = diagnose(&documents(&[(BLOCKED_DEVQ, 1)]));
        assert!(advice[0].explanation.contains("driver"));
    }

    #[test]
    fn a_waiting_document_with_nothing_in_front_is_reported() {
        assert_eq!(codes(&documents(&[(0, 180)])), ["document-not-starting"]);
        // A finished document does not hold the next one back.
        assert_eq!(
            codes(&documents(&[(PRINTED | RETAINED, 900), (0, 180)])),
            ["document-not-starting", "documents-finished"]
        );
        // Neither does one that is only kept.
        assert_eq!(
            codes(&documents(&[(RETAINED, 900), (0, 180)])),
            ["document-not-starting", "document-kept"]
        );
    }

    #[test]
    fn other_document_states() {
        assert_eq!(codes(&documents(&[(RETAINED, 180)])), ["document-kept"]);
        assert_eq!(codes(&documents(&[(RETAINED, 10)])), ["ok"]);
        assert_eq!(codes(&documents(&[(DELETING, 180)])), ["document-stuck"]);
        assert_eq!(
            codes(&documents(&[(PRINTED, 5), (PRINTED, 5)])),
            ["ok", "documents-finished"]
        );
        let advice = diagnose(&documents(&[(1, 5)]));
        assert_eq!(advice[0].code, "document-paused");
        assert_eq!(
            advice[0].fix,
            Some(Fix::ResumeJob {
                queue: "Till".into(),
                id: 1
            })
        );
        let mut facts = healthy();
        facts.queues.as_mut().unwrap()[0].jobs = Err("access denied".into());
        assert_eq!(codes(&facts), ["documents-unreadable"]);
    }

    #[test]
    fn stuck_documents_are_counted_without_those_behind_them() {
        let count = |jobs: &[(u32, i64)], attributes| {
            let mut facts = documents(jobs);
            let entry = &mut facts.queues.as_mut().unwrap()[0];
            entry.queue.attributes = attributes;
            let jobs = entry.jobs.as_ref().unwrap();
            stuck_documents(&entry.queue, jobs, facts.now, &Limits::default()).len()
        };
        assert_eq!(count(&[(PRINTING, 180), (0, 170), (0, 160)], 0), 1);
        assert_eq!(count(&[(PAPEROUT, 180), (0, 170)], 0), 1);
        assert_eq!(count(&[(PAPEROUT, 5)], 0), 0);
        assert_eq!(count(&[(0, 180)], 0), 1);
        // Work offline: the queue is the reason, not the document.
        assert_eq!(count(&[(0, 180)], 0x400), 0);
        assert_eq!(count(&[(RETAINED, 180), (1, 180), (PRINTED, 180)], 0), 0);
    }

    #[test]
    fn a_document_without_a_time_is_never_called_stuck() {
        let mut facts = documents(&[(PRINTING, 900)]);
        facts.queues.as_mut().unwrap()[0].jobs.as_mut().unwrap()[0].submitted = None;
        assert_eq!(codes(&facts), ["ok"]);
    }

    #[test]
    fn problems_come_before_warnings_and_notes() {
        let mut facts = documents(&[(RETAINED, 900), (PAPEROUT, 5)]);
        facts.serial_conflict = true;
        facts.default_printer = Some("Office".into());
        facts.status = StatusFact::NotAsked;
        let advice = diagnose(&facts);
        assert!(advice.is_sorted_by_key(|a| std::cmp::Reverse(a.severity)));
        assert_eq!(
            codes(&facts),
            [
                "document-fault",
                "document-kept",
                "shared-serial",
                "status-not-read",
                "not-default"
            ]
        );
    }

    #[test]
    fn a_network_printer_has_no_windows_findings() {
        let mut facts = healthy();
        facts.network = true;
        facts.usb_port = None;
        facts.queues = Ok(Vec::new());
        facts.spooler = Spooler::Unknown;
        assert_eq!(codes(&facts), ["ok"]);
        facts.status = StatusFact::Refused("no route".into());
        assert_eq!(codes(&facts), ["not-reachable"]);
        // Another Wrongta program is talking to it, so it can be reached.
        let busy = format!("tcp:192.0.2.1:9100 {}.", crate::net::BUSY);
        facts.status = StatusFact::Refused(busy);
        assert_eq!(codes(&facts), ["status-refused"]);
    }

    #[test]
    fn a_fault_that_windows_reports_for_the_queue_is_passed_on() {
        let mut facts = healthy();
        // PRINTER_STATUS_PAPER_OUT and PRINTER_STATUS_DOOR_OPEN.
        facts.queues.as_mut().unwrap()[0].queue.status = 0x0040_0010;
        let advice = diagnose(&facts);
        assert_eq!(advice[0].code, "queue-fault");
        assert_eq!(advice[0].severity, Severity::Warning);
        let text = &advice[0].explanation;
        assert!(text.contains("out of paper, the printer's cover is open"));
        with_documents(&mut facts, &[(0, 5)]);
        assert_eq!(diagnose(&facts)[0].severity, Severity::Problem);
        // "Busy", "printing" and "power save" are not faults.
        facts.queues.as_mut().unwrap()[0].queue.status = 0x0100_0600;
        assert_eq!(codes(&facts), ["ok"]);
    }

    #[test]
    fn a_document_that_cannot_be_removed_is_not_to_be_cancelled_again() {
        for status in [DELETING, PRINTING | DELETING] {
            let advice = diagnose(&documents(&[(status, 180)]));
            assert_eq!(advice[0].code, "document-stuck");
            assert_eq!(advice[0].fix, None);
            assert!(advice[0].action.contains("restart Windows"));
            assert!(!advice[0].action.contains("cancel"));
        }
    }

    #[test]
    fn printed_documents_do_not_count_as_waiting() {
        let kept = PRINTED | RETAINED;
        let advice = diagnose(&documents(&[(PRINTING, 180), (kept, 170), (0, 160)]));
        let text = &advice[0].explanation;
        assert!(text.contains("One more document is behind it"), "{text}");
    }

    #[test]
    fn advice_never_names_documents_or_users() {
        let facts = documents(&[(PRINTING, 900), (PAPEROUT, 900), (RETAINED, 900), (1, 9)]);
        for advice in diagnose(&facts) {
            let text = format!("{advice:?}");
            assert!(
                !text.contains("private") && !text.contains("alice"),
                "{text}"
            );
        }
    }

    #[test]
    fn spans_are_readable() {
        for (seconds, text) in [
            (1, "1 second"),
            (119, "119 seconds"),
            (120, "2 minutes"),
            (7_200, "2 hours"),
            (200_000, "2 days"),
        ] {
            assert_eq!(span(Duration::from_secs(seconds)), text);
        }
    }

    #[test]
    fn queues_are_matched_by_port_or_by_name() {
        let queue = Queue {
            name: "Receipts".into(),
            ports: vec!["USB001".into()],
            ..Queue::default()
        };
        let mut usb = crate::sim::demo_printers().remove(0);
        usb.usb_port = Some("usb001".into());
        assert!(prints_to(&queue, &usb));
        usb.usb_port = Some("USB002".into());
        assert!(!prints_to(&queue, &usb));
        usb.usb_port = None;
        assert!(!prints_to(&queue, &usb));
        for (name, same) in [("receipts", true), ("Receipts 2", false)] {
            let mut backend = crate::raw_queue::QueueBackend::new(name.into());
            let printer = backend.printers().unwrap().remove(0);
            assert_eq!(prints_to(&queue, &printer), same);
        }
    }

    #[test]
    fn a_windows_queue_gets_no_advice_about_usb_or_the_status() {
        use crate::monitor::{evaluate, Health};
        let mut backend = crate::raw_queue::QueueBackend::new("Till".into());
        let printer = backend.printers().unwrap().remove(0);
        let refused = StatusFact::Refused("nothing can be read".into());
        let mut facts = Facts {
            queues: healthy().queues,
            default_printer: healthy().default_printer,
            spooler: Spooler::Running,
            ..gather(&printer, refused)
        };
        assert_eq!(codes(&facts), ["ok", "status-not-read"]);
        assert!(diagnose(&facts).iter().all(|a| a.fix != Some(Fix::QueryStatus)));
        let verdict = evaluate(&facts, &Limits::default());
        assert_eq!((verdict.health, verdict.connected), (Health::Ok, None));
        with_documents(&mut facts, &[(PAPEROUT, 900)]);
        assert_eq!(codes(&facts)[0], "document-fault");
        facts.queues = Ok(Vec::new());
        let advice = diagnose(&facts);
        assert_eq!(advice[0].code, "queue-missing");
        assert!(advice[0].title.contains("Till"), "{}", advice[0].title);
    }

    #[test]
    fn a_blocked_usb_id_is_named_once() {
        let ids = [(0x0FE6, 0x8800), (0x0DD4, 0x0285), (0x0FE6, 0x8800)];
        assert_eq!(
            distinct(ids.into_iter()),
            [(0x0DD4, 0x0285), (0x0FE6, 0x8800)]
        );
    }

    #[test]
    fn facts_can_be_gathered_on_any_system() {
        let printer = crate::sim::demo_printers().remove(1);
        let facts = gather(&printer, StatusFact::NotAsked);
        assert_eq!(facts.printer, printer.port_name);
        assert!(facts.serial_conflict);
        assert!(!diagnose(&facts).is_empty());
        let network = "192.0.2.1".parse::<crate::net::NetAddress>().unwrap();
        assert!(gather(&network.printer(), StatusFact::NotAsked).network);
        let missing = gather_missing("RongtaUSB PORT:SN-1");
        assert_eq!(diagnose(&missing)[0].code, "printer-missing");
    }
}
