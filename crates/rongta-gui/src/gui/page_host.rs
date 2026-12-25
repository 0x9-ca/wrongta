//! The pages of [`crate::pages`] in the window.
//!
//! [`pages`] is the list of them. A line there gives a page its place: the
//! tab it is on and its name in the row below the tabs, which appears as soon
//! as a tab has more than one page. Everything else works for every listed
//! page. This file tells it about the window ([`PageEnv`]), carries out what
//! it asks for ([`PageAction`]) and tells it how a print ended.

use eframe::egui;

use rongta_app::App;
use rongta_escpos::StatusReport;
use rongta_usb::UsbPrinter;

use super::jobs::{BackendKind, DeviceOp, JobKey};
use super::{RongtaGui, Tab};
use crate::pages::codes::CodesPage;
use crate::pages::copy_setup::CopySetup;
use crate::pages::documents::Documents;
use crate::pages::hardware::HardwarePage;
use crate::pages::image::ImagePage;
use crate::pages::raw::RawPage;
use crate::pages::receipt::ReceiptPage;
use crate::pages::report::Report;
use crate::pages::sheets::SheetsPage;
use crate::pages::text::TextPage;
use crate::pages::troubleshoot::Troubleshoot;
use crate::pages::{PageAction, PageEnv};

/// A page in a file of its own. It scrolls itself in the area it gets.
pub(super) trait Page {
    fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction>;

    /// Called before every frame, also when another page is shown or the window
    /// is minimised, for work that goes on, such as a series of receipts.
    fn go_on(&mut self, _env: &PageEnv<'_>) -> Option<PageAction> {
        None
    }

    /// The last [`PageAction::Send`] of this page has ended, or could not
    /// start. The window shows the error.
    fn sent(&mut self, _ok: bool) {}

    /// What closing the window would lose, one sentence each.
    fn unfinished(&self) -> Vec<String> {
        Vec::new()
    }

    /// The printers were looked for again. `error` says why that failed.
    fn refreshed(&mut self, _error: Option<&str>) {}

    /// The status of `printer` was asked for, here or on the Status page.
    fn status_read(
        &mut self,
        _printer: &UsbPrinter,
        _result: &Result<(), String>,
        _status: Option<StatusReport>,
        _raw: Option<[Option<u8>; 4]>,
    ) {
    }

    /// Carries out [`PageAction::CreateReport`] of this page.
    fn create_report(&mut self, _ctx: &egui::Context, _synchronous: bool, _app: &App) {}
}

/// Pages that need nothing but [`Page::show`], which they have as a method of
/// the same name.
macro_rules! simple_pages {
    ($($page:ty),* $(,)?) => {
        $(impl Page for $page {
            fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
                <$page>::show(self, ui, env)
            }
        })*
    };
}

simple_pages!(
    TextPage,
    CodesPage,
    ImagePage,
    SheetsPage,
    HardwarePage,
    RawPage,
    Documents,
);

impl Page for CopySetup {
    fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        CopySetup::show(self, ui, env)
    }

    fn refreshed(&mut self, _error: Option<&str>) {
        CopySetup::refreshed(self);
    }
}

impl Page for ReceiptPage {
    fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        ReceiptPage::show(self, ui, env)
    }

    fn go_on(&mut self, env: &PageEnv<'_>) -> Option<PageAction> {
        self.continue_run(env)
    }

    fn sent(&mut self, ok: bool) {
        ReceiptPage::sent(self, ok);
    }

    fn unfinished(&self) -> Vec<String> {
        ReceiptPage::unfinished(self)
    }
}

impl Page for Troubleshoot {
    fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        Troubleshoot::show(self, ui, env)
    }

    fn refreshed(&mut self, error: Option<&str>) {
        Troubleshoot::refreshed(self, error);
    }

    fn status_read(
        &mut self,
        printer: &UsbPrinter,
        result: &Result<(), String>,
        status: Option<StatusReport>,
        raw: Option<[Option<u8>; 4]>,
    ) {
        Troubleshoot::status_read(self, printer, result, status, raw);
    }
}

impl Page for Report {
    fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        Report::show(self, ui, env)
    }

    fn create_report(&mut self, ctx: &egui::Context, synchronous: bool, app: &App) {
        self.create(ctx, synchronous, app);
    }
}

/// A page with its place in the window.
pub(super) struct Entry {
    pub(super) tab: Tab,
    /// Its name in the row of pages, which is its heading as well.
    pub(super) name: &'static str,
    pub(super) page: Box<dyn Page>,
}

fn entry(tab: Tab, name: &'static str, page: impl Page + 'static) -> Entry {
    Entry {
        tab,
        name,
        page: Box::new(page),
    }
}

/// The page that finds out why a printer does not print or is missing.
const HELP_PAGE: &str = "Printer does not print";

/// Every page, in the order in which a tab shows them.
pub(super) fn pages() -> Vec<Entry> {
    vec![
        entry(Tab::Print, "Text", TextPage::default()),
        entry(Tab::Print, "Codes", CodesPage::default()),
        entry(Tab::Print, "Pictures", ImagePage::default()),
        entry(Tab::Print, "Receipts", ReceiptPage::default()),
        entry(Tab::Print, "Test pages", SheetsPage::default()),
        entry(Tab::Print, "Paper and drawer", HardwarePage::default()),
        entry(Tab::Print, "Raw data", RawPage::default()),
        entry(Tab::Settings, "Copy a setup", CopySetup::default()),
        entry(Tab::Status, HELP_PAGE, Troubleshoot::default()),
        entry(Tab::Status, "Support report", Report::default()),
        entry(Tab::Windows, "Waiting documents", Documents::default()),
    ]
}

/// The name of the page that the window itself has on a tab, for the row of
/// pages. `None`: it has none, and the tab shows listed pages only.
pub(super) fn own_page(tab: Tab) -> Option<&'static str> {
    Some(match tab {
        Tab::Print => return None,
        Tab::Settings => "Printer settings",
        Tab::Status => "Printer status",
        Tab::Windows => "Driver and queues",
        other => other.label(),
    })
}

impl RongtaGui {
    /// The pages of `tab` with their names. `None` stands for the window's
    /// own page.
    fn pages_of(&self, tab: Tab) -> Vec<(&'static str, Option<usize>)> {
        let own = own_page(tab).map(|name| (name, None));
        let listed = self.pages.iter().enumerate();
        let listed = listed.filter(|(_, entry)| entry.tab == tab);
        own.into_iter()
            .chain(listed.map(|(index, entry)| (entry.name, Some(index))))
            .collect()
    }

    /// The listed page that the tab shows now.
    pub(super) fn listed_page(&self) -> Option<usize> {
        let pages = self.pages_of(self.tab);
        let chosen = self.chosen_pages.get(&self.tab);
        let shown = pages
            .iter()
            .find(|(name, _)| Some(name) == chosen)
            .or(pages.first());
        shown.and_then(|(_, index)| *index)
    }

    /// The row with the pages of this tab, if it has more than one.
    pub(super) fn page_choice(&mut self, ui: &mut egui::Ui, compact: bool) {
        let pages = self.pages_of(self.tab);
        if pages.len() < 2 {
            return;
        }
        let now = self.listed_page();
        let mut chosen = now;
        let mut choices = |ui: &mut egui::Ui| {
            for (name, index) in &pages {
                ui.selectable_value(&mut chosen, *index, *name);
            }
        };
        if compact {
            let name = pages.iter().find(|(_, index)| *index == now);
            super::frame::in_row(ui, 175.0, |ui, width| {
                egui::ComboBox::from_id_salt("part_of_tab")
                    .selected_text(name.map_or("", |(name, _)| name))
                    .width(width)
                    .truncate()
                    .show_ui(ui, choices)
                    .response
                    .accessible_name(format!("Page of {}", self.tab.label()));
            });
        } else {
            ui.horizontal_wrapped(|ui| choices(ui));
            ui.separator();
        }
        if chosen != now {
            if let Some((name, _)) = pages.iter().find(|(_, index)| *index == chosen) {
                self.chosen_pages.insert(self.tab, name);
            }
        }
    }

    /// Run `call` with a page and what it may know about the window.
    fn with_page(
        &mut self,
        index: usize,
        call: impl FnOnce(&mut dyn Page, &PageEnv<'_>) -> Vec<PageAction>,
    ) -> Vec<PageAction> {
        // The page is changed while the rest of the window is read.
        let mut pages = std::mem::take(&mut self.pages);
        let printer = self.app.selected_printer();
        let name = printer.map_or_else(String::new, |p| self.printer_name(p));
        let env = PageEnv {
            printer,
            printer_name: &name,
            ready: self.device_ready(),
            settings: &self.app.settings,
            width_dots: self.width_dots(),
            settings_dir: &self.app.settings_dir,
            files_dir: self.files_dir.as_deref(),
            demo: matches!(self.backend, BackendKind::Demo(_)),
            synchronous: self.jobs.synchronous(),
        };
        let actions = call(pages[index].page.as_mut(), &env);
        self.pages = pages;
        actions
    }

    /// Draw the listed page `index` and do what it asks for.
    pub(super) fn show_listed_page(&mut self, ui: &mut egui::Ui, index: usize) {
        let ctx = ui.ctx().clone();
        let actions = ui
            .push_id(("page", index), |ui| {
                self.with_page(index, |page, env| page.show(ui, env))
            })
            .inner;
        self.do_page_actions(&ctx, index, actions);
    }

    /// Let the pages go on with their work.
    pub(super) fn run_pages(&mut self, ctx: &egui::Context) {
        for index in 0..self.pages.len() {
            let actions = self.with_page(index, |page, env| Vec::from_iter(page.go_on(env)));
            self.do_page_actions(ctx, index, actions);
        }
    }

    /// Carry out what the page `index` asked for.
    fn do_page_actions(&mut self, ctx: &egui::Context, index: usize, actions: Vec<PageAction>) {
        for action in actions {
            match action {
                PageAction::Send {
                    label,
                    data,
                    private,
                } => {
                    let key = self.app.selected_printer().map(JobKey::device);
                    let started = self.try_device_op(&label, DeviceOp::Page { data, private });
                    match key.filter(|_| started) {
                        // The end of the job goes back to the page.
                        Some(key) => {
                            self.page_prints.insert(key, index);
                        }
                        None => self.pages[index].page.sent(false),
                    }
                }
                PageAction::Toast { message, ok } => self.toast(message, ok),
                PageAction::Error(message) => self.report_error(message),
                PageAction::Refresh => self.refresh(),
                PageAction::LoadSettings(settings) => self.load_page_settings(*settings),
                PageAction::LoadQueueSettings(settings) => self.load_queue_settings(settings),
                PageAction::QueryStatus => {
                    self.start_device_op("Query status", DeviceOp::QueryStatus);
                }
                PageAction::CreateReport => {
                    let synchronous = self.jobs.synchronous();
                    let page = &mut self.pages[index].page;
                    page.create_report(ctx, synchronous, &self.app);
                }
                PageAction::OpenWindowsPage => self.open_own_page(Tab::Windows),
                PageAction::OpenSettings { queue } => {
                    self.open_own_page(Tab::Settings);
                    self.settings_queue_tab = queue;
                }
            }
            // What the action changed is drawn in the next frame.
            ctx.request_repaint();
        }
    }

    /// Show the window's own page of `tab`.
    pub(super) fn open_own_page(&mut self, tab: Tab) {
        self.tab = tab;
        self.chosen_pages.remove(&tab);
    }

    /// Show the page that finds out why the printer does not print.
    pub(super) fn open_help(&mut self) {
        self.tab = Tab::Status;
        self.chosen_pages.insert(Tab::Status, HELP_PAGE);
    }

    /// Tell the page whose print has ended how it went.
    pub(super) fn page_print_ended(&mut self, key: &JobKey, ok: bool) {
        if let Some(index) = self.page_prints.remove(key) {
            self.pages[index].page.sent(ok);
        }
    }

    fn load_page_settings(&mut self, settings: rongta_settings::PrinterSettings) {
        if let Err(e) = self.app.require_printer() {
            self.toast(e, false);
            return;
        }
        self.fill_in_settings(settings);
        self.toast(
            "The printer settings are filled in. Save them there to keep them.",
            true,
        );
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::super::queue_panel::QueueAccess;
    use super::super::testing::{demo_gui, draw_once, queue_gui, sim, sized};
    use super::*;
    use rongta_app::sim::SimState;
    use rongta_settings::{PrinterSettings, SettingValue};

    /// What a [`Probe`] is to do and what happened to it.
    #[derive(Default)]
    pub(in super::super) struct Record {
        /// Asked for when the page is drawn next.
        pub(in super::super) ask: Vec<PageAction>,
        /// Asked for before the next frame.
        ask_first: Option<PageAction>,
        shown: usize,
        /// The room of the page in the last frame.
        room: egui::Vec2,
        env: Option<(String, bool, u16, bool)>,
        sent: Vec<bool>,
        unfinished: Vec<String>,
        refreshed: Vec<Option<String>>,
        statuses: Vec<Option<StatusReport>>,
        reports: usize,
    }

    /// A page that does what the test says. It is taller than any window and
    /// scrolls itself, as every page does.
    pub(in super::super) struct Probe(pub(in super::super) Rc<RefCell<Record>>);

    impl Page for Probe {
        fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
            let mut record = self.0.borrow_mut();
            record.shown += 1;
            record.room = ui.available_size();
            record.env = Some((
                env.printer_name.to_string(),
                env.ready,
                env.width_dots,
                env.demo,
            ));
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in 0..60 {
                        ui.label(format!("Line {line}"));
                    }
                    let _ = ui.button("Last button");
                });
            std::mem::take(&mut record.ask)
        }

        fn go_on(&mut self, _env: &PageEnv<'_>) -> Option<PageAction> {
            self.0.borrow_mut().ask_first.take()
        }

        fn sent(&mut self, ok: bool) {
            self.0.borrow_mut().sent.push(ok);
        }

        fn unfinished(&self) -> Vec<String> {
            self.0.borrow().unfinished.clone()
        }

        fn refreshed(&mut self, error: Option<&str>) {
            let error = error.map(str::to_string);
            self.0.borrow_mut().refreshed.push(error);
        }

        fn status_read(
            &mut self,
            _printer: &UsbPrinter,
            _result: &Result<(), String>,
            status: Option<StatusReport>,
            _raw: Option<[Option<u8>; 4]>,
        ) {
            self.0.borrow_mut().statuses.push(status);
        }

        fn create_report(&mut self, _ctx: &egui::Context, synchronous: bool, app: &App) {
            assert!(synchronous && !app.printers.is_empty());
            self.0.borrow_mut().reports += 1;
        }
    }

    /// Put a probe on the Activity tab, which has no listed page, and show it.
    pub(in super::super) fn add_probe(gui: &mut RongtaGui) -> Rc<RefCell<Record>> {
        let record = Rc::new(RefCell::new(Record::default()));
        gui.pages
            .push(entry(Tab::Log, "Probe", Probe(record.clone())));
        gui.tab = Tab::Log;
        gui.chosen_pages.insert(Tab::Log, "Probe");
        record
    }

    fn send(data: &[u8], private: bool) -> PageAction {
        PageAction::Send {
            label: "Print receipt".into(),
            data: data.to_vec(),
            private,
        }
    }

    /// Draw the window, which asks for `action`, and take the result in.
    fn ask(gui: &mut RongtaGui, record: &Rc<RefCell<Record>>, action: PageAction) {
        record.borrow_mut().ask.push(action);
        draw_once(gui, &egui::Context::default(), sized(1180.0, 760.0));
        gui.poll_jobs();
    }

    /// Everything the simulated printers received.
    fn written(gui: &RongtaGui) -> Vec<Vec<u8>> {
        sim(gui).writes().into_iter().map(|w| w.data).collect()
    }

    #[test]
    fn a_listed_page_is_shown_and_knows_the_window() {
        let mut gui = demo_gui("page_shown");
        let record = add_probe(&mut gui);
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1180.0, 760.0));
        let name = gui.printer_name(&gui.app.printers[0].clone());
        assert_eq!(record.borrow().env, Some((name, true, 576, true)));
        // The page ends at the edge of the window, so that its own scroll
        // area works.
        let room = record.borrow().room;
        assert!(room.y > 400.0 && room.y < 760.0, "{room:?}");
        // The window's own page takes its place, and the choice of each tab
        // is remembered.
        let shown = record.borrow().shown;
        gui.chosen_pages.remove(&Tab::Log);
        draw_once(&mut gui, &ctx, sized(1180.0, 760.0));
        assert_eq!(record.borrow().shown, shown);
        gui.chosen_pages.insert(Tab::Log, "Probe");
        gui.tab = Tab::Status;
        assert_eq!(gui.listed_page(), None);
        gui.tab = Tab::Log;
        assert_eq!(gui.listed_page(), Some(gui.pages.len() - 1));
    }

    #[test]
    fn a_print_of_a_page_is_sent_and_its_end_is_reported() {
        let mut gui = demo_gui("page_send");
        let record = add_probe(&mut gui);
        ask(&mut gui, &record, send(b"hello\n", false));
        assert_eq!(written(&gui), [b"hello\n".to_vec()]);
        assert_eq!(record.borrow().sent, [true]);
        assert!(gui.page_prints.is_empty());
        // A password is in no log.
        ask(&mut gui, &record, send(b"secret\n", true));
        assert_eq!(record.borrow().sent, [true, true]);
        let hex = "73 65 63 72 65 74";
        assert!(gui.app.log.iter().all(|entry| !entry.message.contains(hex)));
        assert!(gui
            .app
            .log
            .iter()
            .any(|entry| entry.message.contains("not shown")));
        // Without a printer nothing starts, and the page does not wait.
        gui.app.selected = None;
        ask(&mut gui, &record, send(b"hello\n", false));
        assert_eq!(record.borrow().sent, [true, true, false]);
        assert_eq!(written(&gui).len(), 2);
    }

    /// The page should have asked, but the last check is here.
    #[test]
    fn forbidden_data_of_a_page_is_not_sent() {
        let mut gui = demo_gui("page_refused");
        let record = add_probe(&mut gui);
        for private in [false, true] {
            ask(&mut gui, &record, send(b"abc\x1f\x77\x01", private));
            assert!(written(&gui).is_empty());
            let error = gui.app.last_error.take().unwrap();
            assert!(error.contains("nothing was sent"), "{error}");
            // Not even a part of private data is named.
            assert_eq!(error.contains("at byte 3"), !private, "{error}");
        }
        assert_eq!(record.borrow().sent, [false, false]);
    }

    #[test]
    fn a_large_print_waits_for_a_printer_that_is_ready() {
        let mut gui = demo_gui("page_large");
        let record = add_probe(&mut gui);
        let large = vec![b'x'; 20_000];
        let prints = |gui: &RongtaGui| {
            let writes = written(gui).into_iter();
            writes.filter(|data| data.len() == 20_000).count()
        };
        sim(&gui).set_state(SimState::Offline);
        ask(&mut gui, &record, send(&large, false));
        assert_eq!(prints(&gui), 0);
        let error = gui.app.last_error.take().unwrap();
        assert!(error.contains("not ready (offline"), "{error}");
        // A small print fits into the printer's buffer and needs no question.
        ask(&mut gui, &record, send(b"hello\n", false));
        assert_eq!(record.borrow().sent.len(), 2);
        // Some models never answer and print all the same.
        sim(&gui).set_state(SimState::Silent);
        ask(&mut gui, &record, send(&large, false));
        assert_eq!(prints(&gui), 1);
        sim(&gui).set_state(SimState::Ok);
        ask(&mut gui, &record, send(&large, false));
        assert_eq!(prints(&gui), 2);
        assert_eq!(record.borrow().sent.last(), Some(&true));
    }

    #[test]
    fn a_page_goes_on_while_another_one_is_shown() {
        let mut gui = demo_gui("page_hidden");
        let record = add_probe(&mut gui);
        gui.tab = Tab::Dashboard;
        record.borrow_mut().ask_first = Some(send(b"2 of 3\n", false));
        // A minimised window runs this alone and draws nothing.
        let mut frame = eframe::Frame::_new_kittest();
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&sized(1180.0, 760.0), |ctx| {
            eframe::App::logic(&mut gui, ctx, &mut frame);
        });
        gui.poll_jobs();
        assert_eq!(record.borrow().shown, 0);
        assert_eq!(record.borrow().sent, [true]);
        assert_eq!(written(&gui), [b"2 of 3\n".to_vec()]);
        // Closing the window names the work of every page.
        assert!(gui.unsaved_work().is_empty());
        record.borrow_mut().unfinished = vec!["Only 2 of 3 receipts were sent.".into()];
        assert_eq!(gui.unsaved_work(), ["Only 2 of 3 receipts were sent."]);
    }

    #[test]
    fn the_window_does_what_a_page_asks_for() {
        let mut gui = demo_gui("page_actions");
        let record = add_probe(&mut gui);
        ask(&mut gui, &record, PageAction::Error("No file.".into()));
        assert_eq!(gui.app.last_error.as_deref(), Some("No file."));
        let toast = PageAction::Toast {
            message: "Copied.".into(),
            ok: true,
        };
        ask(&mut gui, &record, toast);
        assert_eq!(gui.toast.as_ref().unwrap().message, "Copied.");
        ask(&mut gui, &record, PageAction::Refresh);
        assert_eq!(record.borrow().refreshed, [None]);
        ask(&mut gui, &record, PageAction::QueryStatus);
        assert!(gui.app.status.is_some());
        assert_eq!(record.borrow().statuses.len(), 1);
        assert!(record.borrow().statuses[0].is_some());
        ask(&mut gui, &record, PageAction::CreateReport);
        assert_eq!(record.borrow().reports, 1);

        // Half-typed text belongs to the settings that are replaced.
        gui.text_edits
            .insert("network_ip", ("192.0.".into(), "Invalid address.".into()));
        let mut settings = PrinterSettings::default();
        settings.set("density", SettingValue::Number(3)).unwrap();
        ask(
            &mut gui,
            &record,
            PageAction::LoadSettings(Box::new(settings)),
        );
        assert_eq!(gui.app.settings.get_u32("density"), 3);
        assert!(gui.app.has_unsaved_changes() && gui.text_edits.is_empty());
        // The simulated printers have no Windows queue to fill in.
        let queue = vec![("buzzer", "V1".to_string())];
        ask(&mut gui, &record, PageAction::LoadQueueSettings(queue));
        assert!(gui.queue_panel.edits.is_empty());

        gui.chosen_pages.insert(Tab::Windows, "Probe");
        ask(&mut gui, &record, PageAction::OpenWindowsPage);
        assert!(gui.tab == Tab::Windows && gui.listed_page().is_none());
        for queue in [true, false] {
            gui.open(super::super::places::Place::Listed(gui.pages.len() - 1));
            ask(&mut gui, &record, PageAction::OpenSettings { queue });
            assert!(gui.tab == Tab::Settings && gui.listed_page().is_none());
            assert_eq!(gui.settings_queue_tab, queue);
        }
        // A search that fails is reported as well.
        gui.job_failed(&JobKey::Enumerate, "Refresh failed".into());
        assert_eq!(
            record.borrow().refreshed.last(),
            Some(&Some("Refresh failed".into()))
        );
    }

    #[test]
    fn queue_settings_of_a_page_become_unsaved_changes() {
        let (mut gui, access) = queue_gui("page_queue", &[("Kitchen", "USB001")]);
        let record = add_probe(&mut gui);
        let queue = access.list().unwrap()[0].name.clone();
        let view = access.read(&queue).unwrap();
        let now = view.ticket.selected("buzzer").unwrap().to_string();
        let feature = view.ticket.features.iter().find(|f| f.id == "buzzer");
        let options = feature.unwrap().options.iter().map(|o| o.name.clone());
        let other = options.into_iter().find(|name| *name != now).unwrap();
        for (settings, expected) in [
            // The value it has already is no change, and one that the queue
            // does not have cannot be saved.
            (vec![("buzzer", now)], vec![]),
            (vec![("buzzer", "V99".to_string())], vec![]),
            (
                vec![("buzzer", other.clone())],
                vec![("buzzer", other.clone())],
            ),
        ] {
            ask(&mut gui, &record, PageAction::LoadQueueSettings(settings));
            assert_eq!(gui.queue_panel.edits, expected);
        }
    }
}
