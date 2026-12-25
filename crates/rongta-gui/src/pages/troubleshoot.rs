//! "The printer does not print": the causes in plain words, the most
//! important first, each with what to do about it.
//!
//! The findings come from [`rongta_app::diagnose`]. Opening the page only
//! reads Windows. "Check again" also asks the printer for its status, which
//! the window does (see [`PageAction::QueryStatus`]).
//!
//! The window calls two methods besides [`Troubleshoot::show`]:
//!
//! * [`Troubleshoot::status_read`] after every finished status query, also
//!   one that was started on another page,
//! * [`Troubleshoot::refreshed`] after every finished refresh of the printer
//!   list.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui;
use egui::RichText;
use rongta_app::diagnose::{self, Advice, Facts, Fix, Presence, Severity, StatusFact};
use rongta_app::jobs::Job;
use rongta_app::TestPage;
use rongta_escpos::StatusReport;
use rongta_usb::usb_ids::format_usb_id;
use rongta_usb::UsbPrinter;

use super::documents::{self, Change, Changes, Queues};
use super::{PageAction, PageEnv, Visits, Worker};

/// An older answer of the printer says nothing about now: the paper can have
/// been changed since.
const STATUS_LASTS: Duration = Duration::from_secs(60);

/// What the printer said when it was asked.
struct Answer {
    port_name: String,
    fact: StatusFact,
    at: Instant,
}

/// The result of one check.
struct Checked {
    facts: Facts,
    advice: Vec<Advice>,
    at: SystemTime,
}

/// The troubleshooting page.
#[derive(Default)]
pub(crate) struct Troubleshoot {
    /// Set at the first drawing. The tests put their own here.
    queues: Option<Arc<dyn Queues>>,
    visits: Visits,
    /// The printer the page is about. The outer `None` means that the page
    /// was not shown yet.
    printer: Option<Option<UsbPrinter>>,
    /// Name of the last printer, to name it when it is gone.
    last_name: String,
    answer: Option<Answer>,
    /// The window was asked to query the status.
    asking: bool,
    /// The facts have to be read again.
    outdated: bool,
    /// Why the last refresh could not list the printers.
    list_error: Option<String>,
    worker: Worker<Facts>,
    checked: Option<Checked>,
    changes: Changes,
}

impl Troubleshoot {
    /// Take the result of a status query of `printer`. The arguments are the
    /// result of `App::query_status` and what `App::status` and
    /// `App::status_raw` hold after it.
    pub(crate) fn status_read(
        &mut self,
        printer: &UsbPrinter,
        result: &Result<(), String>,
        status: Option<StatusReport>,
        status_raw: Option<[Option<u8>; 4]>,
    ) {
        let fact = match (result, status) {
            (Ok(()), Some(report)) => StatusFact::Answered(report),
            (Ok(()), None) => StatusFact::NotAsked,
            // The raw answers are stored once the printer was opened.
            (Err(e), _) if status_raw.is_some() => StatusFact::NoAnswer(e.clone()),
            (Err(e), _) => StatusFact::Refused(e.clone()),
        };
        self.answer = Some(Answer {
            port_name: printer.port_name.clone(),
            fact,
            at: Instant::now(),
        });
        self.asking = false;
        self.outdated = true;
    }

    /// The printer list was read again. `error` says why that failed.
    pub(crate) fn refreshed(&mut self, error: Option<&str>) {
        self.list_error = error.map(str::to_string);
        self.answer = None;
        self.outdated = true;
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        let mut actions = Vec::new();
        let queues = self
            .queues
            .get_or_insert_with(|| documents::queues(env.demo))
            .clone();
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.heading("The printer does not print");
                ui.label(match env.printer {
                    Some(_) => format!("This checks {} and its Windows queue.", env.printer_name),
                    None => "No printer is selected, so this checks why it may be missing.".into(),
                });
                ui.add_space(4.0);
                if self.changes.show(ui, env, &queues, &mut actions) {
                    self.outdated = true;
                }
                self.check(ui.ctx(), env, &queues);
                if let Some(result) = self.worker.poll() {
                    match result {
                        Ok(facts) => self.checked = Some(self.judge(facts)),
                        Err(e) => {
                            actions.push(PageAction::Error(format!("The check failed: {e}")));
                        }
                    }
                }
                self.controls(ui, env, &mut actions);
                ui.separator();
                self.findings(ui, env, &mut actions);
            });
        actions
    }

    /// Read the facts when that is due.
    fn check(&mut self, ctx: &egui::Context, env: &PageEnv, queues: &Arc<dyn Queues>) {
        self.outdated |= self.visits.opened(ctx);
        let printer = env.printer.cloned();
        if self.printer.as_ref() != Some(&printer) {
            // Nothing that was found belongs to this printer.
            self.checked = None;
            self.asking = false;
            self.outdated = true;
            self.printer = Some(printer.clone());
        }
        if env.printer.is_some() {
            self.last_name = env.printer_name.to_string();
        }
        if self.asking && env.ready {
            // The window did not start the query and has said why. Without an
            // answer the page would wait for ever.
            self.asking = false;
            self.outdated = true;
        }
        if !self.outdated || self.asking {
            return;
        }
        self.outdated = false;
        let status = match &self.answer {
            Some(answer)
                if printer
                    .as_ref()
                    .is_some_and(|p| p.port_name == answer.port_name)
                    && answer.at.elapsed() < STATUS_LASTS =>
            {
                answer.fact.clone()
            }
            _ => StatusFact::NotAsked,
        };
        let (queues, name) = (queues.clone(), self.last_name.clone());
        self.worker.start(ctx, env.synchronous, move || {
            Ok(queues.facts(printer.as_ref(), &name, status))
        });
    }

    fn judge(&self, mut facts: Facts) -> Checked {
        if let (Presence::Missing, Some(error)) = (&facts.presence, &self.list_error) {
            facts.presence = Presence::Unknown(error.clone());
        }
        Checked {
            advice: diagnose::diagnose(&facts),
            facts,
            at: SystemTime::now(),
        }
    }

    /// Ask the printer for its status through the window.
    fn ask_printer(&mut self, actions: &mut Vec<PageAction>) {
        self.asking = true;
        actions.push(PageAction::QueryStatus);
    }

    fn controls(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        ui.horizontal_wrapped(|ui| {
            let checking = self.asking || self.worker.is_running();
            let hint = "Reads the Windows queue and asks the printer for its status. Nothing is \
                        sent while Windows is printing.";
            let button = egui::Button::new("Check again");
            if ui
                .add_enabled(!checking, button)
                .on_hover_text(hint)
                .clicked()
            {
                if env.ready {
                    self.ask_printer(actions);
                } else {
                    self.outdated = true;
                    if env.printer.is_none() {
                        actions.push(PageAction::Refresh);
                    }
                }
            }
            if checking {
                ui.spinner();
                ui.label(if self.asking {
                    "Asking the printer..."
                } else {
                    "Reading the Windows print queues..."
                });
            } else if let Some(checked) = &self.checked {
                let time = rongta_app::time_text(checked.at);
                ui.label(RichText::new(format!("Checked at {time}")).weak());
            }
        });
    }

    fn findings(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        // Taken out, because the buttons change the page.
        let Some(checked) = self.checked.take() else {
            return;
        };
        for (index, advice) in checked.advice.iter().enumerate() {
            if index == 1 {
                ui.add_space(8.0);
                ui.label(RichText::new("Other things to check").strong());
            }
            ui.push_id((index, advice.code), |ui| {
                ui.group(|ui| {
                    ui.set_min_width(ui.available_width());
                    advice_ui(ui, advice, index == 0);
                    if let Some(fix) = &advice.fix {
                        self.fix_ui(ui, env, &checked.facts, fix, actions);
                    }
                });
            });
        }
        self.checked = Some(checked);
    }

    /// The button for `fix`, or how to do it by hand.
    fn fix_ui(
        &mut self,
        ui: &mut egui::Ui,
        env: &PageEnv,
        facts: &Facts,
        fix: &Fix,
        actions: &mut Vec<PageAction>,
    ) {
        match fix {
            Fix::Refresh => {
                if ui.button("Look for printers").clicked() {
                    actions.push(PageAction::Refresh);
                }
            }
            Fix::QueryStatus => {
                let button = egui::Button::new("Ask the printer");
                if ui.add_enabled(env.ready && !self.asking, button).clicked() {
                    self.ask_printer(actions);
                }
            }
            Fix::PrintTestPage => {
                let button = egui::Button::new("Print a test page");
                if ui.add_enabled(env.ready, button).clicked() {
                    actions.push(PageAction::Send {
                        label: "Test page".into(),
                        data: TestPage::default().encode(),
                        private: false,
                    });
                }
            }
            Fix::AddQueue => {
                if ui.button("Open the page to set it up").clicked() {
                    actions.push(PageAction::OpenWindowsPage);
                }
            }
            Fix::AllowUsbId(vid, pid) => {
                let command = format!("wrongta-tool usb-ids add {}", format_usb_id((*vid, *pid)));
                ui.label(
                    "Open a terminal as administrator in the folder of this program and run this \
                     command. Then look for printers again.",
                );
                ui.label(RichText::new(&command).monospace());
                if ui.button("Copy the command").clicked() {
                    ui.ctx().copy_text(command);
                }
            }
            Fix::CancelJob { queue, id } => {
                self.document_button(ui, facts, queue, *id, Change::Cancel);
            }
            Fix::ResumeJob { queue, id } => {
                self.document_button(ui, facts, queue, *id, Change::Resume);
            }
        }
    }

    fn document_button(
        &mut self,
        ui: &mut egui::Ui,
        facts: &Facts,
        queue: &str,
        id: u32,
        change: Change,
    ) {
        let Some(job) = document(facts, queue, id) else {
            return;
        };
        let button = egui::Button::new(change.button(job));
        if ui.add_enabled(!self.changes.busy(), button).clicked() {
            self.changes.ask(change, queue, job);
        }
    }
}

fn document<'a>(facts: &'a Facts, queue: &str, id: u32) -> Option<&'a Job> {
    let queues = facts.queues.as_ref().ok()?;
    let entry = queues.iter().find(|entry| entry.queue.name == queue)?;
    entry.jobs.as_ref().ok()?.iter().find(|job| job.id == id)
}

fn advice_ui(ui: &mut egui::Ui, advice: &Advice, first: bool) {
    let title = RichText::new(&advice.title).strong();
    ui.label(if first { title.heading() } else { title });
    // The word says it to people who cannot tell the colours apart.
    match advice.severity {
        Severity::Problem => {
            ui.colored_label(ui.visuals().error_fg_color, "This keeps it from printing");
        }
        Severity::Warning => {
            ui.colored_label(ui.visuals().warn_fg_color, "This can keep it from printing");
        }
        Severity::Info => {}
    }
    ui.label(&advice.explanation);
    ui.label(format!("What to do: {}", advice.action));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::documents::tests::{edit, printer, spooler, NARROW, PAGE};
    use crate::pages::documents::Simulated;
    use crate::pages::testing::{click, env, show, Shown};
    use rongta_settings::PrinterSettings;

    const PAUSED: u32 = 0x1;
    const PRINTING: u32 = 0x10;

    struct Bench {
        ctx: egui::Context,
        page: Troubleshoot,
        printer: Option<UsbPrinter>,
        ready: bool,
        settings: PrinterSettings,
    }

    impl Bench {
        fn new(spooler: &Arc<Simulated>) -> Self {
            Bench {
                ctx: egui::Context::default(),
                page: Troubleshoot {
                    queues: Some(spooler.clone()),
                    ..Troubleshoot::default()
                },
                printer: Some(printer()),
                ready: true,
                settings: PrinterSettings::default(),
            }
        }

        /// The page once a dialog has found its place.
        fn draw(&mut self, size: egui::Vec2) -> Shown {
            let mut env = env(self.printer.as_ref(), &self.settings);
            env.ready &= self.ready;
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env));
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env))
        }

        fn click(&mut self, label: &str) -> Shown {
            let mut env = env(self.printer.as_ref(), &self.settings);
            env.ready &= self.ready;
            click(&self.ctx, PAGE, label, |ui| self.page.show(ui, &env))
        }

        /// What the window does with a status query.
        fn answer(&mut self, status: Option<StatusReport>, error: &str) {
            let printer = self.printer.clone().unwrap();
            let result = match status {
                Some(_) => Ok(()),
                None => Err(error.to_string()),
            };
            self.page.status_read(&printer, &result, status, None);
        }

        fn codes(&self) -> Vec<&'static str> {
            let checked = self.page.checked.as_ref().unwrap();
            checked.advice.iter().map(|advice| advice.code).collect()
        }
    }

    fn paper_out() -> StatusReport {
        let mut report = StatusReport::default();
        report.paper.paper_end = true;
        report.offline.paper_end = true;
        report
    }

    #[test]
    fn the_printer_is_asked_through_the_window() {
        let mut bench = Bench::new(&spooler(&[]));
        let shown = bench.draw(PAGE);
        assert!(shown.has("This checks Kitchen"));
        assert!(shown.has("No problem found"));
        assert!(shown.has("Other things to check"));
        assert!(shown.actions.is_empty(), "{:?}", shown.actions);
        assert_eq!(bench.codes(), ["ok", "status-not-read"]);

        assert_eq!(
            bench.click("Check again").actions,
            [PageAction::QueryStatus]
        );
        // The window runs the query.
        bench.ready = false;
        let shown = bench.draw(PAGE);
        assert!(shown.has("Asking the printer..."));
        bench.answer(Some(paper_out()), "");
        bench.ready = true;
        let shown = bench.draw(PAGE);
        assert_eq!(bench.codes(), ["paper-out"]);
        assert!(shown.has("The printer is out of paper"));
        assert!(shown.has("This keeps it from printing"));
        assert!(shown.has("What to do: Put in a new roll"));
        assert!(shown.has("Checked at"));
        assert_eq!(
            bench.click("Ask the printer").actions,
            [PageAction::QueryStatus]
        );
    }

    #[test]
    fn a_query_that_never_started_does_not_block_the_page() {
        let mut bench = Bench::new(&spooler(&[]));
        bench.click("Check again");
        // The window refused it, so the printer is ready and has no answer.
        let shown = bench.draw(PAGE);
        assert!(!shown.has("Asking the printer"));
        assert_eq!(bench.codes(), ["ok", "status-not-read"]);
    }

    #[test]
    fn answers_of_other_printers_and_old_answers_do_not_count() {
        let mut bench = Bench::new(&spooler(&[]));
        bench.answer(Some(paper_out()), "");
        bench.draw(PAGE);
        assert_eq!(bench.codes(), ["paper-out"]);
        bench.printer = Some(rongta_app::sim::demo_printers().remove(1));
        bench.draw(PAGE);
        assert!(!bench.codes().contains(&"paper-out"));

        bench.printer = Some(printer());
        bench.answer(Some(paper_out()), "");
        let answer = bench.page.answer.as_mut().unwrap();
        let Some(old) = answer.at.checked_sub(STATUS_LASTS) else {
            return; // The computer was started a moment ago.
        };
        answer.at = old;
        bench.draw(PAGE);
        assert_eq!(bench.codes(), ["ok", "status-not-read"]);
    }

    #[test]
    fn failed_queries_are_explained() {
        let mut bench = Bench::new(&spooler(&[]));
        bench.answer(None, "Windows is printing");
        let shown = bench.draw(PAGE);
        assert!(bench.codes().contains(&"status-refused"));
        assert!(shown.has("Windows is printing"));
        let printer = printer();
        let error = Err("timed out".to_string());
        bench
            .page
            .status_read(&printer, &error, None, Some([None; 4]));
        bench.draw(PAGE);
        assert!(bench.codes().contains(&"status-no-answer"));
    }

    #[test]
    fn a_stuck_document_is_cancelled_after_the_question() {
        let spooler = spooler(&[PRINTING, 0]);
        let mut bench = Bench::new(&spooler);
        let shown = bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "document-stuck");
        assert!(shown.has("Document 1 in Till may be stuck"));
        bench.click("Cancel document");
        let shown = bench.draw(PAGE);
        assert!(shown.has("Cancel this document?") && shown.has("Receipt 1"));
        assert_eq!(spooler.documents("Till").unwrap().len(), 2);
        // The dialog is drawn on top, after the page.
        let env = env(bench.printer.as_ref(), &bench.settings);
        let place = shown
            .texts
            .iter()
            .rposition(|(text, _)| text == "Cancel document");
        let pos = shown.texts[place.unwrap()].1.center();
        for pressed in [true, false] {
            let events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            show(&bench.ctx, PAGE, events, |ui| bench.page.show(ui, &env));
        }
        assert_eq!(spooler.documents("Till").unwrap().len(), 1);
        // The next document waits because it is behind nothing any more.
        let shown = bench.draw(PAGE);
        assert!(shown.has("Switch the printer off and on before the next one"));
        assert_eq!(bench.codes()[0], "document-not-starting");
    }

    #[test]
    fn a_paused_document_can_be_resumed() {
        let mut bench = Bench::new(&spooler(&[PAUSED]));
        assert!(bench.draw(PAGE).has("Document 1 in Till is paused"));
        bench.click("Resume");
        assert!(bench.draw(PAGE).has("Resume this document?"));
    }

    #[test]
    fn a_missing_printer_is_looked_for() {
        let spooler = spooler(&[]);
        let mut bench = Bench::new(&spooler);
        bench.draw(PAGE);
        bench.printer = None;
        let shown = bench.draw(PAGE);
        assert_eq!(bench.codes(), ["printer-missing"]);
        assert!(shown.has("Windows does not see the printer"));
        assert_eq!(
            bench.page.checked.as_ref().unwrap().facts.printer,
            "Kitchen"
        );
        assert_eq!(
            bench.click("Look for printers").actions,
            [PageAction::Refresh]
        );
        assert_eq!(bench.click("Check again").actions, [PageAction::Refresh]);
        // The refresh failed, so nobody knows whether it is missing.
        bench.page.refreshed(Some("access denied"));
        assert!(bench.draw(PAGE).has("access denied"));
        assert_eq!(bench.codes(), ["printers-unreadable"]);
        bench.page.refreshed(None);
        bench.draw(PAGE);
        assert_eq!(bench.codes(), ["printer-missing"]);
        // It is connected again.
        bench.printer = Some(printer());
        bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "ok");
    }

    #[test]
    fn administrator_steps_are_explained_and_not_done() {
        let spooler = spooler(&[]);
        spooler.lock().queues = Ok(Vec::new());
        let mut bench = Bench::new(&spooler);
        assert!(bench.draw(PAGE).has("This needs administrator rights."));
        let shown = bench.click("Open the page to set it up");
        assert_eq!(shown.actions, [PageAction::OpenWindowsPage]);

        spooler.lock().blocked_usb_ids = vec![(0x0DD4, 0x0285)];
        bench.printer = None;
        bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "usb-id-not-allowed");
        let shown = bench.click("Copy the command");
        assert_eq!(shown.copied, ["wrongta-tool usb-ids add 0DD4:0285"]);
        assert!(shown.actions.is_empty());
    }

    #[test]
    fn the_test_page_is_the_usual_one() {
        let mut bench = Bench::new(&spooler(&[]));
        let mut online = StatusReport::default();
        online.printer.online = true;
        bench.answer(Some(online), "");
        let shown = bench.click("Print a test page");
        assert_eq!(
            shown.actions,
            [PageAction::Send {
                label: "Test page".into(),
                data: TestPage::default().encode(),
                private: false
            }]
        );
        bench.ready = false;
        assert!(bench.click("Print a test page").actions.is_empty());
    }

    #[test]
    fn opening_the_page_again_reads_the_queue_again() {
        let spooler = spooler(&[0]);
        let mut bench = Bench::new(&spooler);
        bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "document-not-starting");
        edit(&spooler, |job| job.status = PAUSED);
        bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "document-not-starting");
        // Another page was shown meanwhile.
        show(&bench.ctx, PAGE, Vec::new(), |_| Vec::new());
        bench.draw(PAGE);
        assert_eq!(bench.codes()[0], "document-paused");
    }

    #[test]
    fn the_page_fits_a_narrow_window() {
        let spooler = spooler(&[PRINTING, PAUSED]);
        {
            let mut facts = spooler.lock();
            facts.default_printer = Some("Office printer on the second floor".into());
            facts.blocked_usb_ids = vec![(0x0DD4, 0x0285)];
            facts.serial_conflict = true;
        }
        for size in [PAGE, NARROW] {
            let mut bench = Bench::new(&spooler);
            let shown = bench.draw(size);
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
            for label in [
                "Check again",
                "Cancel document",
                "Resume",
                "Ask the printer",
            ] {
                assert!(shown.has_whole(label), "{label} at {size}");
            }
            bench.printer = None;
            let shown = bench.draw(size);
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
            assert!(shown.has_whole("Copy the command"));
        }
    }
}
