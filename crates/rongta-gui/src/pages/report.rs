//! The support report: collected on request, shown in full and saved or
//! copied only by the user. The program sends it nowhere.
//!
//! The page cannot see the printers, the status and the log. It returns
//! [`PageAction::CreateReport`], and the window then calls
//! [`Report::create`] with its `App`.

use eframe::egui;
use rongta_app::report::{self, Inputs};
use rongta_app::user_files::Readers;
use rongta_app::{diagnose, App};

use super::files::NewFile;
use super::{column, main_button, PageAction, PageEnv, Worker};

/// What a report leaves out, and why.
const LEFT_OUT: [&str; 5] = [
    "The name and key of your Wi-Fi, because others could use your network with them.",
    "The names of documents and of the people who printed them, because they tell what was \
     printed and by whom.",
    "What was sent to the printer, because receipts can hold names and amounts. The report says \
     only how many bytes it was.",
    "Whole serial numbers. The last characters stay, so that two printers can be told apart.",
    "Your user name where it is part of a folder.",
];

const STAYS_IN: &str = "The report does hold the names of your print queues, printer models, USB \
                        IDs, the addresses of network printers, error messages and names of \
                        files. No program recognises everything that is private, so read the text \
                        before you share it.";

/// The page "Support report".
pub(crate) struct Report {
    /// Reads the facts. The tests put their own here.
    collect: fn(&App) -> Inputs,
    collecting: Worker<String>,
    /// The report as the user may have changed it.
    text: Option<String>,
    file: NewFile,
    demo: bool,
}

impl Default for Report {
    fn default() -> Self {
        Report {
            collect,
            collecting: Worker::default(),
            text: None,
            file: NewFile::new("wrongta-report"),
            demo: false,
        }
    }
}

impl Report {
    /// Collect the facts and make the report. The window calls this for
    /// [`PageAction::CreateReport`]. It reads Windows on a worker thread and
    /// sends nothing to a printer.
    pub(crate) fn create(&mut self, ctx: &egui::Context, synchronous: bool, app: &App) {
        let (collect, app, demo) = (self.collect, copy_of(app), self.demo);
        self.collecting.start(ctx, synchronous, move || {
            let mut inputs = collect(&app);
            if demo {
                let note = "The printers are simulated (--demo).".to_string();
                inputs.sections.insert(0, ("Demo".into(), vec![note]));
            }
            Ok(report::build(&inputs))
        });
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        let mut actions = Vec::new();
        self.demo = env.demo;
        match self.collecting.poll() {
            Some(Ok(text)) => self.text = Some(text),
            Some(Err(e)) => {
                actions.push(PageAction::Error(format!(
                    "The report could not be made: {e}"
                )));
            }
            None => {}
        }
        column(ui, "report", |ui| {
            ui.heading("Support report");
            ui.label(
                "One text with what a support person needs to know: versions, printers, \
                     queues, findings and the Activity log. Wrongta sends it to nobody. You \
                     decide who gets it.",
            );
            egui::CollapsingHeader::new("What is left out, and why")
                .default_open(true)
                .show(ui, |ui| {
                    for line in LEFT_OUT {
                        ui.label(format!("- {line}"));
                    }
                    ui.label(STAYS_IN);
                });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let label = match self.text {
                    None => "Create report",
                    Some(_) => "Create it again",
                };
                let collecting = self.collecting.is_running();
                let button = main_button(ui, label);
                if ui.add_enabled(!collecting, button).clicked() {
                    actions.push(PageAction::CreateReport);
                }
                if collecting {
                    ui.spinner();
                    ui.label("Collecting the facts. This can take a few seconds.");
                }
            });
            if self.text.is_some() {
                self.text_ui(ui, env, &mut actions);
            }
        });
        actions
    }

    /// The whole text, and what the user can do with it.
    fn text_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        let Some(text) = &mut self.text else {
            return;
        };
        ui.separator();
        let label =
            ui.label(egui::RichText::new("The report. You can still change it here.").strong());
        egui::ScrollArea::vertical()
            .id_salt("report text")
            .max_height(360.0)
            .show(ui, |ui| {
                let edit = egui::TextEdit::multiline(text)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY);
                ui.add(edit).labelled_by(label.id);
            });
        ui.add_space(4.0);
        if ui.button("Copy all of it").clicked() {
            ui.ctx().copy_text(text.clone());
            actions.push(PageAction::Toast {
                message: "The report is on the clipboard".into(),
                ok: true,
            });
        }
        let text = || (text.clone(), Readers::Usual);
        self.file
            .show(ui, env, "Save report", true, text, actions);
    }
}

/// The parts of `app` that a report is made from, for the worker thread.
fn copy_of(app: &App) -> App {
    let mut copy = App::new(app.settings_dir.clone());
    copy.printers = app.printers.clone();
    copy.selected = app.selected;
    copy.settings = app.settings.clone();
    copy.status = app.status;
    copy.status_raw = app.status_raw;
    copy.load_warnings = app.load_warnings.clone();
    copy.log = app.log.clone();
    copy
}

/// The facts of this computer.
fn collect(app: &App) -> Inputs {
    let mut inputs = Inputs::collect(app);
    if app.printers.is_empty() {
        let findings = diagnose::diagnose(&diagnose::gather_missing(""));
        inputs.findings.push(("No printer".into(), findings));
    }
    if !app.load_warnings.is_empty() {
        let problems = app.load_warnings.clone();
        inputs
            .sections
            .push(("Problems with the saved settings".into(), problems));
    }
    #[cfg(windows)]
    {
        let options = rongta_driver::driver_files::DriverAddOptions::default();
        let (checks, _) = rongta_driver::install::check_only(&app.printers, options);
        inputs.driver_files = checks.lines().map(str::to_string).collect();
    }
    inputs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::documents::tests::{printer, NARROW, PAGE};
    use crate::pages::testing::{click, env, show, Shown, TestDir};
    use rongta_app::diagnose::QueueFacts;
    use rongta_app::jobs::{Job, Queue};
    use rongta_app::LogEntry;
    use rongta_settings::PrinterSettings;

    /// The facts of a computer with a private document in its queue.
    fn facts(app: &App) -> Inputs {
        let mut inputs = Inputs {
            version: "9.9.9".into(),
            now: 1_000_000,
            printers: app.printers.clone(),
            log: app.log.clone(),
            queues: Some(Ok(vec![QueueFacts {
                queue: Queue {
                    name: "Till".into(),
                    jobs: 1,
                    ..Queue::default()
                },
                jobs: Ok(vec![Job {
                    id: 7,
                    document: "divorce.pdf".into(),
                    user: "anna".into(),
                    ..Job::default()
                }]),
            }])),
            ..Inputs::default()
        };
        inputs.redaction.add_settings(&app.settings);
        inputs
    }

    struct Bench {
        ctx: egui::Context,
        page: Report,
        app: App,
        settings: PrinterSettings,
    }

    impl Bench {
        fn new() -> Self {
            let mut app = App::new("unused");
            app.printers = vec![printer()];
            app.selected = Some(0);
            app.settings.set_text("wifi_key", "s3cret-pass").unwrap();
            app.log.push(LogEntry::error("the key is s3cret-pass"));
            Bench {
                ctx: egui::Context::default(),
                page: Report {
                    collect: facts,
                    ..Report::default()
                },
                app,
                settings: PrinterSettings::default(),
            }
        }

        fn draw(&mut self, size: egui::Vec2) -> Shown {
            let env = env(None, &self.settings);
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env))
        }

        fn click(&mut self, label: &str) -> Shown {
            let env = env(None, &self.settings);
            click(&self.ctx, PAGE, label, |ui| self.page.show(ui, &env))
        }

        /// Create a report as the window does.
        fn create(&mut self) {
            assert_eq!(
                self.click("Create report").actions,
                [PageAction::CreateReport]
            );
            self.page.create(&self.ctx, true, &self.app);
            self.draw(PAGE);
        }
    }

    #[test]
    fn the_whole_text_is_shown_before_it_is_saved() {
        let mut bench = Bench::new();
        let shown = bench.draw(PAGE);
        assert!(shown.has("Wrongta sends it to nobody"));
        assert!(shown.has("The names of documents and of the people"));
        assert!(!shown.has("Save report"));
        bench.create();
        let shown = bench.draw(PAGE);
        let text = bench.page.text.clone().unwrap();
        assert!(shown.has_whole(&text), "the page shows a part only");
        assert!(text.contains("Version: 9.9.9") && text.contains("Till"));
        for private in ["s3cret", "divorce", "anna"] {
            assert!(!text.contains(private), "{private} in {text}");
        }
    }

    #[test]
    fn the_report_is_copied_and_saved_as_the_user_left_it() {
        let folder = TestDir::new("report");
        let path = folder.path().join("report.txt");
        let mut bench = Bench::new();
        bench.create();
        bench.page.text = Some("shortened by the user".into());
        let shown = bench.click("Copy all of it");
        assert_eq!(shown.copied, ["shortened by the user"]);
        assert!(matches!(
            shown.actions[..],
            [PageAction::Toast { ok: true, .. }]
        ));

        // With the quotes of "Copy as path".
        bench.page.file.set_path(&format!("\"{}\"", path.display()));
        let shown = bench.click("Save report");
        assert!(shown.actions.is_empty(), "{:?}", shown.actions);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "shortened by the user"
        );
        assert!(bench
            .draw(PAGE)
            .has(&format!("Saved as {}", path.display())));
        let copied = bench.click("Copy the path").copied;
        assert_eq!(copied, [path.display().to_string()]);

        // A second report does not replace the first.
        bench.page.text = Some("other".into());
        let shown = bench.click("Save report");
        assert!(
            matches!(&shown.actions[..], [PageAction::Error(e)] if e.contains("exists already")),
            "{:?}",
            shown.actions
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "shortened by the user"
        );
        assert!(!bench.draw(PAGE).has("Saved as"));
        assert_eq!(folder.files(), 1);
    }

    #[test]
    fn the_facts_of_this_computer_can_be_collected() {
        let mut bench = Bench::new();
        bench.app.printers.clear();
        bench.app.selected = None;
        bench.app.load_warnings = vec!["line 3: unknown setting".into()];
        bench.page.collect = collect;
        let (settings, printer) = (PrinterSettings::default(), printer());
        let mut env = env(Some(&printer), &settings);
        env.demo = true;
        show(&bench.ctx, PAGE, Vec::new(), |ui| bench.page.show(ui, &env));
        bench.page.create(&bench.ctx, true, &bench.app);
        show(&bench.ctx, PAGE, Vec::new(), |ui| bench.page.show(ui, &env));
        let text = bench.page.text.unwrap();
        assert!(text.contains("The printers are simulated"), "{text}");
        assert!(text.contains("printer-missing"), "{text}");
        assert!(
            text.contains("[Problems with the saved settings]\nline 3"),
            "{text}"
        );
        assert!(!text.contains("s3cret"), "{text}");
        // The copy for the worker has everything the report is made from.
        bench.app.printers = vec![printer];
        bench.app.selected = Some(0);
        bench.app.status_raw = Some([Some(0x12); 4]);
        let copy = copy_of(&bench.app);
        assert_eq!(copy.selected_printer(), bench.app.selected_printer());
        assert_eq!(copy.status_raw, bench.app.status_raw);
        assert_eq!(copy.log, bench.app.log);
    }

    #[test]
    fn the_page_fits_a_narrow_window() {
        for size in [PAGE, NARROW] {
            let mut bench = Bench::new();
            bench.create();
            bench.page.file.set_path("/tmp/r.txt");
            bench.draw(size);
            let shown = bench.draw(size);
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
            for label in ["Create it again", "Copy all of it", "Save report"] {
                assert!(shown.has_whole(label), "{label} at {size}");
            }
        }
    }
}
