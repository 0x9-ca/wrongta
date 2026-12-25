//! Copying the setup of a printer to another one, or to a file and back.
//!
//! A setup ([`Bundle`]) holds the settings profile and the settings of the
//! printer's Windows queue. The page only takes and compares setups. What it
//! loads goes into the Settings tab as unsaved changes
//! ([`PageAction::LoadSettings`], [`PageAction::LoadQueueSettings`]), where
//! the user saves it and sends it to the printer as usual.
//!
//! A copy for another printer takes the way through the text of a file as
//! well, so both hold exactly the same.

use std::path::Path;

use eframe::egui;
use egui::RichText;
use rongta_app::backup::{self, Addresses, Bundle, QueueBackup, QueuePlan, SettingChange};
use rongta_app::jobs::{self, Queue};
use rongta_app::printer_props::{self, PrinterProps};
use rongta_app::queue::{self, QueueSettings, Scope};
use rongta_app::{net, user_files, App};
use rongta_driver::DRIVER_VARIANTS;
use rongta_settings::ConfigGroup;
use rongta_usb::UsbPrinter;

use super::report::{typed_path, NewFile};
use super::{PageAction, PageEnv, Visits, Worker};

/// The Windows queue of a printer with its settings.
#[derive(Clone)]
struct QueueState {
    queue: Queue,
    settings: QueueSettings,
    properties: PrinterProps,
}

/// The queue that the Windows queue settings tab shows for `printer`: the
/// first one of our driver on its port.
fn read_queue(printer: &UsbPrinter) -> Result<Option<QueueState>, String> {
    let Some(port) = printer.usb_port.as_deref() else {
        return Ok(None);
    };
    let ours = |queue: &Queue| {
        let driver = |variant: &rongta_driver::DriverVariant| variant.name == queue.driver;
        DRIVER_VARIANTS.iter().any(driver) && queue.uses_port(port)
    };
    let Some(queue) = jobs::queues()?.into_iter().find(ours) else {
        return Ok(None);
    };
    Ok(Some(QueueState {
        settings: queue::read(&queue.name)?,
        properties: printer_props::read(&queue.name)?,
        queue,
    }))
}

/// A setup the user can load.
struct Setup {
    bundle: Bundle,
    /// "copied from Kitchen" or "from C:\Users\...".
    source: String,
    /// Port name of the printer it was copied from.
    copied_from: Option<String>,
}

fn open(path: &Path) -> Result<Setup, String> {
    let text =
        user_files::read_text(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    let bundle =
        Bundle::from_text(&text).map_err(|e| format!("Cannot use {}: {e}", path.display()))?;
    Ok(Setup {
        bundle,
        source: format!("from {}", path.display()),
        copied_from: None,
    })
}

/// What the user still has to do after loading a setup.
struct Loaded {
    settings: bool,
    /// Groups of settings that are kept in the printer itself.
    groups: Vec<&'static str>,
    /// Queue settings that were filled in.
    queue: bool,
    /// Those of them that apply to every user of the computer.
    for_everyone: Vec<String>,
}

/// The page "Copy a setup".
pub(crate) struct CopySetup {
    /// Reads the Windows queue. The tests put their own here.
    read_queue: fn(&UsbPrinter) -> Result<Option<QueueState>, String>,
    visits: Visits,
    /// The printer the page is about. The outer `None` means that the page
    /// was not shown yet.
    printer: Option<Option<UsbPrinter>>,
    reader: Worker<Option<QueueState>>,
    /// The queue of the selected printer, `None` until it was read.
    queue: Option<Result<Option<QueueState>, String>>,
    with_queue: bool,
    with_secrets: bool,
    file: NewFile,
    /// The file to open.
    path: String,
    opener: Worker<Setup>,
    setup: Option<Setup>,
    with_addresses: bool,
    loaded: Option<Loaded>,
}

impl Default for CopySetup {
    fn default() -> Self {
        CopySetup {
            read_queue,
            visits: Visits::default(),
            printer: None,
            reader: Worker::default(),
            queue: None,
            with_queue: true,
            with_secrets: false,
            file: NewFile::new("wrongta-setup"),
            path: String::new(),
            opener: Worker::default(),
            setup: None,
            with_addresses: false,
            loaded: None,
        }
    }
}

impl CopySetup {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        let mut actions = Vec::new();
        self.follow_printer(ui.ctx(), env);
        match self.opener.poll() {
            Some(Ok(setup)) => self.take(setup),
            Some(Err(e)) => actions.push(PageAction::Error(e)),
            None => {}
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.heading("Copy a setup");
                ui.label(
                    "Give a printer the same setup as another one, or keep the setup of a \
                     printer in a file. Logos stored in the printer and the paper size of the \
                     Windows queue are not part of it.",
                );
                if self.setup.is_some() {
                    self.compare(ui, env, &mut actions);
                }
                ui.separator();
                self.source(ui, env, &mut actions);
                ui.separator();
                self.file_to_open(ui, env, &mut actions);
            });
        actions
    }

    /// Read the queue of the selected printer when the page is opened and
    /// when another printer is selected.
    fn follow_printer(&mut self, ctx: &egui::Context, env: &PageEnv) {
        let opened = self.visits.opened(ctx);
        let printer = env.printer.cloned();
        if self.printer.as_ref() != Some(&printer) {
            self.queue = None;
            self.loaded = None;
            // Asked again for each printer: these can do harm.
            self.with_secrets = false;
            self.with_addresses = false;
        } else if !opened {
            if let Some(read) = self.reader.poll() {
                self.queue = Some(read);
            }
            return;
        }
        self.printer = Some(printer.clone());
        let read_queue = self.read_queue;
        // The demo has no queues, and the queue of a network printer cannot
        // be told from others.
        let printer = printer.filter(|p| !env.demo && !net::is_network_printer(p));
        self.reader.start(ctx, env.synchronous, move || {
            printer.as_ref().map_or(Ok(None), read_queue)
        });
        if let Some(read) = self.reader.poll() {
            self.queue = Some(read);
        }
    }

    /// Show `setup` next to the settings of the selected printer.
    fn take(&mut self, setup: Setup) {
        self.setup = Some(setup);
        self.loaded = None;
        self.with_addresses = false;
    }

    // -- Taking a setup -------------------------------------------------

    /// The setup of the selected printer.
    fn bundle(&self, env: &PageEnv) -> Bundle {
        let mut app = App::new(env.settings_dir);
        app.printers = env.printer.cloned().into_iter().collect();
        app.selected = env.printer.map(|_| 0);
        app.settings = env.settings.clone();
        let mut bundle = Bundle::from_app(&app);
        if let (true, Some(Ok(Some(state)))) = (self.with_queue, &self.queue) {
            bundle.queue = Some(QueueBackup::new(
                &state.queue,
                Scope::CurrentUser,
                &state.settings,
                &state.properties,
            ));
        }
        bundle
    }

    /// What to take from the selected printer, and where to.
    fn source(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        let Some(printer) = env.printer else {
            ui.label(RichText::new("Take the setup of a printer").strong());
            ui.label("Select a printer in the list on the left.");
            return;
        };
        ui.label(RichText::new(format!("Take the setup of {}", env.printer_name)).strong());
        ui.label("This takes the values on the Settings tab, also those that are not saved yet.");
        let warn = ui.visuals().warn_fg_color;
        // Without its queue settings the setup would be incomplete unseen.
        let mut complete = true;
        match &self.queue {
            None => {
                ui.checkbox(&mut self.with_queue, "Also its Windows queue settings");
                complete = !self.with_queue;
                if self.with_queue {
                    ui.horizontal_wrapped(|ui| {
                        ui.spinner();
                        ui.label("Reading the settings of the Windows queue...");
                    });
                }
            }
            Some(Ok(Some(state))) => {
                let label = format!(
                    "Also the settings of its Windows queue {}",
                    state.queue.name
                );
                ui.checkbox(&mut self.with_queue, label);
            }
            Some(Ok(None)) => {
                ui.label(
                    "Wrongta knows no Windows queue of this printer, so the setup holds no queue \
                     settings.",
                );
            }
            Some(Err(e)) => {
                ui.colored_label(
                    warn,
                    "The settings of its Windows queue could not be read and are left out.",
                );
                ui.label(e);
            }
        }
        let bundle = self.bundle(env);
        if bundle.has_secrets() {
            ui.checkbox(&mut self.with_secrets, "Also the Wi-Fi key");
            if self.with_secrets {
                ui.colored_label(
                    warn,
                    "Everybody who gets the file can read the key and use your network.",
                );
            } else {
                ui.label(RichText::new("The Wi-Fi key is left out.").weak());
            }
        }
        let with_secrets = self.with_secrets;
        let button = egui::Button::new("Copy for another printer");
        if ui.add_enabled(complete, button).clicked() {
            match Bundle::from_text(&bundle.to_text(with_secrets)) {
                Ok(bundle) => self.take(Setup {
                    bundle,
                    source: format!("copied from {}", env.printer_name),
                    copied_from: Some(printer.port_name.clone()),
                }),
                Err(e) => actions.push(PageAction::Error(format!(
                    "This setup cannot be copied: {e}"
                ))),
            }
        }
        ui.add_space(4.0);
        ui.label("Or keep it in a file:");
        let text = || bundle.to_text(with_secrets);
        self.file
            .show(ui, env, "Save setup", complete, text, actions);
    }

    fn file_to_open(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        let label = ui.label(RichText::new("Use a setup from a file").strong());
        let field = egui::TextEdit::singleline(&mut self.path)
            .hint_text("Paste the path or drop the file here")
            .desired_width(600.0);
        ui.add(field).labelled_by(label.id);
        let dropped = ui
            .ctx()
            .input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if let Some(file) = dropped.first() {
            self.path = file.path().display().to_string();
        }
        let ready = !self.opener.is_running();
        let clicked = ui
            .add_enabled(ready, egui::Button::new("Open setup"))
            .clicked();
        if clicked || (ready && !dropped.is_empty()) {
            match typed_path(&self.path, self.file.folder()) {
                Ok(path) => self
                    .opener
                    .start(ui.ctx(), env.synchronous, move || open(&path)),
                Err(e) => actions.push(PageAction::Error(e)),
            }
        }
    }

    // -- Loading a setup ------------------------------------------------

    /// What the setup would change, and the button that loads it.
    fn compare(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        // Taken out, because the controls change the page.
        let Some(setup) = self.setup.take() else {
            return;
        };
        ui.separator();
        ui.label(RichText::new(format!("Setup {}", setup.source)).strong());
        self.compare_with_printer(ui, env, &setup, actions);
        if !ui.button("Put this setup away").clicked() {
            self.setup = Some(setup);
        }
    }

    fn compare_with_printer(
        &mut self,
        ui: &mut egui::Ui,
        env: &PageEnv,
        setup: &Setup,
        actions: &mut Vec<PageAction>,
    ) {
        let Some(printer) = env.printer else {
            ui.label("Now select the printer that should get it in the list on the left.");
            return;
        };
        if setup.copied_from.as_ref() == Some(&printer.port_name) {
            ui.label(format!(
                "This is the setup of {}. Now select the printer that should get it in the list \
                 on the left.",
                env.printer_name
            ));
            return;
        }
        if let Some(loaded) = &self.loaded {
            next_steps(ui, env, loaded);
            return;
        }
        let warn = ui.visuals().warn_fg_color;
        let model = printer.model.as_deref().unwrap_or_default();
        let other = &setup.bundle.model;
        if !model.is_empty() && !other.is_empty() && !model.eq_ignore_ascii_case(other) {
            ui.colored_label(
                warn,
                format!(
                    "The setup is from the model {other} and this printer is the model {model}. \
                     Check the paper width before you save."
                ),
            );
        }
        let merged = |addresses| setup.bundle.merged_into(env.settings, addresses);
        let (keep, take) = (merged(Addresses::Keep), merged(Addresses::Restore));
        if keep != take {
            ui.checkbox(&mut self.with_addresses, "Also the network addresses");
            if self.with_addresses {
                ui.colored_label(
                    warn,
                    "Two printers with the same address disturb each other. Take the addresses \
                     only when this printer replaces the other one.",
                );
            } else {
                ui.label(
                    RichText::new(
                        "This printer keeps its own network addresses, because two printers must \
                         not have the same.",
                    )
                    .weak(),
                );
            }
        }
        let settings = if self.with_addresses { take } else { keep };
        let changes = backup::diff(env.settings, &settings);
        if setup.bundle.queue.is_some() && self.queue.is_none() {
            // Without the queue the list of changes would be incomplete.
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label("Reading the settings of the Windows queue...");
            });
            return;
        }
        let plan = self.queue_changes(ui, setup);
        ui.label(format!("What changes for {}:", env.printer_name));
        for change in &changes {
            change_ui(ui, change.label, &change.before, &change.after);
        }
        let queue_changes = || {
            plan.iter()
                .flat_map(|plan| plan.ticket.iter().chain(&plan.properties))
        };
        for change in queue_changes() {
            let label = format!("Windows queue, {}", change.label);
            change_ui(ui, &label, &change.before, &change.after);
        }
        let queue_changed = queue_changes().next().is_some();
        if changes.is_empty() && !queue_changed {
            ui.label("Nothing. The Settings tab shows these values already.");
            return;
        }
        ui.label(
            RichText::new(
                "Loading fills in the Settings tab. Nothing is saved or sent to the printer \
                 until you do that there.",
            )
            .strong(),
        );
        // Not while the window sends or saves the settings that are shown.
        let button = egui::Button::new("Load into the Settings tab");
        if ui.add_enabled(env.ready, button).clicked() {
            self.loaded = Some(Loaded {
                settings: !changes.is_empty(),
                groups: groups(&changes),
                queue: queue_changed,
                for_everyone: plan
                    .iter()
                    .flat_map(|plan| &plan.properties)
                    .map(|change| change.label.clone())
                    .collect(),
            });
            if queue_changed {
                let edits = queue_changes().map(|change| (change.id, change.option.clone()));
                actions.push(PageAction::LoadQueueSettings(edits.collect()));
            }
            if !changes.is_empty() {
                actions.push(PageAction::LoadSettings(Box::new(settings)));
            }
        }
    }

    /// The changes to the Windows queue of the selected printer. Says so
    /// when the setup has queue settings that cannot be used.
    fn queue_changes(&self, ui: &mut egui::Ui, setup: &Setup) -> Option<QueuePlan> {
        let wanted = setup.bundle.queue.as_ref()?;
        let reason = match self.queue.as_ref()? {
            Ok(None) => "This printer has no Windows queue that Wrongta knows.".to_string(),
            Err(e) => format!("The Windows queue could not be read. {e}"),
            // For every user, so that no change is left out.
            Ok(Some(state)) => {
                match wanted.plan(&state.settings, &state.properties, Scope::AllUsers) {
                    Ok(plan) => return Some(plan),
                    Err(e) => format!("The Windows queue cannot take them: {e}"),
                }
            }
        };
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("The Windows queue settings of this setup are left out. {reason}"),
        );
        None
    }
}

/// One line per changed setting.
fn change_ui(ui: &mut egui::Ui, label: &str, before: &str, after: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{label}:"));
        ui.label(before);
        ui.label(RichText::new("becomes").weak());
        ui.label(RichText::new(after).strong());
    });
}

/// The groups of settings kept in the printer that `changes` touches.
fn groups(changes: &[SettingChange]) -> Vec<&'static str> {
    ConfigGroup::ALL
        .into_iter()
        .filter(|group| changes.iter().any(|c| group.ids().contains(&c.id)))
        .map(ConfigGroup::label)
        .collect()
}

fn next_steps(ui: &mut egui::Ui, env: &PageEnv, loaded: &Loaded) {
    ui.label(
        RichText::new(format!(
            "The setup is filled in for {}, but it is not saved and the printer does not have it \
             yet. What is left to do:",
            env.printer_name
        ))
        .strong(),
    );
    let mut steps = Vec::new();
    if loaded.settings {
        steps.push("Open the Settings tab, look at the values and press Save.".to_string());
    }
    if !loaded.groups.is_empty() {
        let groups = loaded.groups.join(", ");
        steps.push(if env.printer.is_some_and(net::is_network_printer) {
            format!(
                "The printer itself keeps these settings: {groups}. They cannot be sent over the \
                 network, so connect it by USB once."
            )
        } else {
            format!(
                "The printer itself keeps these settings: {groups}. Send each of them with its \
                 own button on the Settings tab."
            )
        });
    }
    if loaded.queue {
        steps.push("Open the Windows queue settings and save them there too.".to_string());
    }
    if !loaded.for_everyone.is_empty() {
        steps.push(format!(
            "These apply to every user of this computer and need an administrator to save them: \
             {}.",
            loaded.for_everyone.join(", ")
        ));
    }
    for (number, step) in (1..).zip(steps) {
        ui.label(format!("{number}. {step}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::documents::tests::{printer, NARROW, PAGE};
    use crate::pages::report::tests::Folder;
    use crate::pages::testing::{click, env, show, Shown};
    use rongta_app::queue::{QueueFeature, QueueOption};
    use rongta_settings::PrinterSettings;

    /// The queue settings of the first demo printer differ from those of the
    /// others.
    fn queue_of(printer: &UsbPrinter) -> Result<Option<QueueState>, String> {
        let first = printer.port_name == self::printer().port_name;
        let options = [("Partial", "Partial cut"), ("NoCut", "No cut")];
        let (cut, drawer) = if first {
            ("NoCut", "V1")
        } else {
            ("Partial", "V0")
        };
        Ok(Some(QueueState {
            queue: Queue {
                name: if first { "Till" } else { "Bar" }.into(),
                driver: DRIVER_VARIANTS[0].name.into(),
                ..Queue::default()
            },
            settings: QueueSettings {
                features: vec![QueueFeature {
                    id: "cut_mode",
                    ns: "ns0000".into(),
                    name: "cut_mode".into(),
                    label: "Paper cut".into(),
                    options: options
                        .map(|(name, label)| QueueOption {
                            ns: "ns0000".into(),
                            name: name.into(),
                            label: label.into(),
                        })
                        .to_vec(),
                }],
                selected: vec![("cut_mode", cut.into())],
                level: 9,
            },
            properties: PrinterProps {
                values: vec![("drawer_kick", drawer.into())],
            },
        }))
    }

    fn no_queue(_: &UsbPrinter) -> Result<Option<QueueState>, String> {
        Ok(None)
    }

    fn unreadable(_: &UsbPrinter) -> Result<Option<QueueState>, String> {
        Err("access denied".into())
    }

    fn other_printer() -> UsbPrinter {
        rongta_app::sim::demo_printers().remove(2)
    }

    /// Settings that differ from the defaults in every way that matters.
    fn changed() -> PrinterSettings {
        let mut settings = PrinterSettings::default();
        settings.set_bool("paper_save_top", true).unwrap();
        settings.set_text("network_ip", "10.0.0.7").unwrap();
        settings.set_text("wifi_key", "s3cret-pass").unwrap();
        settings
    }

    struct Bench {
        ctx: egui::Context,
        page: CopySetup,
        printer: Option<UsbPrinter>,
        settings: PrinterSettings,
        ready: bool,
    }

    impl Bench {
        fn new(read_queue: fn(&UsbPrinter) -> Result<Option<QueueState>, String>) -> Self {
            Bench {
                ctx: egui::Context::default(),
                page: CopySetup {
                    read_queue,
                    ..CopySetup::default()
                },
                printer: Some(printer()),
                settings: changed(),
                ready: true,
            }
        }

        fn draw_with(&mut self, size: egui::Vec2, change: impl FnOnce(&mut PageEnv)) -> Shown {
            let mut env = env(self.printer.as_ref(), &self.settings);
            env.ready = self.ready;
            change(&mut env);
            show(&self.ctx, size, Vec::new(), |ui| self.page.show(ui, &env))
        }

        fn draw(&mut self, size: egui::Vec2) -> Shown {
            self.draw_with(size, |_| ())
        }

        fn click(&mut self, label: &str) -> Shown {
            let mut env = env(self.printer.as_ref(), &self.settings);
            env.ready = self.ready;
            click(&self.ctx, PAGE, label, |ui| self.page.show(ui, &env))
        }

        /// Select another printer that has the default settings.
        fn select_other(&mut self) {
            self.printer = Some(other_printer());
            self.settings = PrinterSettings::default();
        }
    }

    /// The settings and the queue settings that the page asked to load.
    fn loaded(shown: &Shown) -> (PrinterSettings, Vec<(&'static str, String)>) {
        let (mut settings, mut queue) = (None, Vec::new());
        for action in &shown.actions {
            match action {
                PageAction::LoadSettings(loaded) => settings = Some(loaded),
                PageAction::LoadQueueSettings(loaded) => queue.clone_from(loaded),
                other => panic!("{other:?}"),
            }
        }
        (*settings.expect("no settings").clone(), queue)
    }

    #[test]
    fn a_setup_is_copied_to_the_printer_selected_next() {
        let mut bench = Bench::new(queue_of);
        bench.draw(PAGE);
        assert!(bench.click("Copy for another printer").actions.is_empty());
        let shown = bench.draw(PAGE);
        assert!(shown.has("Setup copied from Kitchen"));
        assert!(shown.has("Now select the printer that should get it"));
        assert!(!shown.has("Load into the Settings tab"));

        bench.select_other();
        let shown = bench.draw(PAGE);
        for text in [
            "The setup is from the model RP80 and this printer is the model RP58",
            "This printer keeps its own network addresses",
            "Windows queue, Paper cut:",
            "Partial cut",
            "No cut",
            "Nothing is saved or sent to the printer until you do that there.",
        ] {
            assert!(shown.has(text), "{text} in {:?}", shown.texts);
        }
        assert!(!shown.has("10.0.0.7") && !shown.has("s3cret"));
        let shown = bench.click("Load into the Settings tab");
        let (settings, queue) = loaded(&shown);
        assert!(settings.get_bool("paper_save_top"));
        assert_ne!(settings.get_str("network_ip"), "10.0.0.7");
        assert_eq!(settings.get_str("wifi_key"), "");
        assert_eq!(
            queue,
            [
                ("cut_mode", "NoCut".to_string()),
                ("drawer_kick", "V1".to_string())
            ]
        );

        // What is left to do stays on the page.
        bench.settings = settings;
        let shown = bench.draw(PAGE);
        assert!(shown.has("it is not saved and the printer does not have it yet"));
        assert!(shown.has("press Save"));
        assert!(shown.has(ConfigGroup::PaperSave.label()));
        assert!(shown.has("Open the Windows queue settings"));
        assert!(shown.has("need an administrator"));
        assert!(!shown.has("Load into the Settings tab"));
        bench.click("Put this setup away");
        assert!(!bench.draw(PAGE).has("Setup copied from"));
    }

    #[test]
    fn addresses_and_the_key_are_copied_only_when_ticked() {
        let mut bench = Bench::new(no_queue);
        let shown = bench.draw(PAGE);
        assert!(shown.has("The Wi-Fi key is left out."));
        bench.click("Also the Wi-Fi key");
        assert!(bench
            .draw(PAGE)
            .has("Everybody who gets the file can read the key"));
        bench.click("Copy for another printer");
        bench.select_other();
        bench.click("Also the network addresses");
        let shown = bench.draw(PAGE);
        assert!(shown.has("Two printers with the same address disturb each other"));
        assert!(shown.has("10.0.0.7") && !shown.has("s3cret"));
        let (settings, queue) = loaded(&bench.click("Load into the Settings tab"));
        assert_eq!(settings.get_str("network_ip"), "10.0.0.7");
        assert_eq!(settings.get_str("wifi_key"), "s3cret-pass");
        assert!(queue.is_empty());

        // Both have to be ticked again for the next printer.
        bench.printer = Some(printer());
        bench.settings = changed();
        bench.draw(PAGE);
        assert!(!bench.page.with_secrets && !bench.page.with_addresses);
    }

    #[test]
    fn a_setup_is_kept_in_a_file() {
        let folder = Folder::new("setup");
        let path = folder.0.join("till.txt");
        let mut bench = Bench::new(queue_of);
        bench.draw(PAGE);
        bench.page.file.set_path(&path);
        let shown = bench.click("Save setup");
        assert!(shown.actions.is_empty(), "{:?}", shown.actions);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("10.0.0.7") && text.contains("NoCut"));
        assert!(!text.contains("s3cret"), "{text}");
        assert!(bench.draw(PAGE).has("Saved as"));

        bench.select_other();
        bench.page.path = path.display().to_string();
        bench.click("Open setup");
        let shown = bench.draw(PAGE);
        assert!(shown.has(&format!("Setup from {}", path.display())));
        let (settings, queue) = loaded(&bench.click("Load into the Settings tab"));
        assert!(settings.get_bool("paper_save_top"));
        assert_eq!(queue.len(), 2);

        // A setup from a file can also go back to its own printer.
        bench.printer = Some(printer());
        assert!(bench.draw(PAGE).has("Load into the Settings tab"));
    }

    #[test]
    fn a_dropped_file_is_opened_and_a_wrong_one_is_refused() {
        #[derive(Debug)]
        struct Dropped(std::path::PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &Path {
                &self.0
            }

            fn bytes(&self) -> Result<Vec<u8>, String> {
                Err("the page reads the file itself".into())
            }
        }
        let folder = Folder::new("drop");
        let path = folder.0.join("letter.txt");
        std::fs::write(&path, "Dear customer").unwrap();
        let mut bench = Bench::new(no_queue);
        bench.draw(PAGE);
        let drop_file = |bench: &mut Bench| {
            let env = env(bench.printer.as_ref(), &bench.settings);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, PAGE)),
                dropped_files: vec![std::sync::Arc::new(Dropped(path.clone()))],
                ..Default::default()
            };
            let _ = bench.ctx.run_ui(input, |ui| {
                bench.page.show(ui, &env);
            });
        };
        drop_file(&mut bench);
        let shown = bench.draw(PAGE);
        assert!(
            matches!(&shown.actions[..], [PageAction::Error(e)] if e.contains("letter.txt")),
            "{:?}",
            shown.actions
        );
        assert!(bench.page.setup.is_none());
        let bundle = Bundle::from_text(&{
            let env = env(bench.printer.as_ref(), &bench.settings);
            bench.page.bundle(&env).to_text(false)
        });
        std::fs::write(&path, bundle.unwrap().to_text(false)).unwrap();
        drop_file(&mut bench);
        assert!(bench.draw(PAGE).has("Setup from"));
    }

    #[test]
    fn queue_settings_that_cannot_be_used_are_named() {
        let mut bench = Bench::new(queue_of);
        bench.click("Copy for another printer");
        bench.select_other();
        for (read_queue, reason) in [
            (
                no_queue as fn(&UsbPrinter) -> _,
                "no Windows queue that Wrongta knows",
            ),
            (unreadable, "access denied"),
        ] {
            bench.page.read_queue = read_queue;
            // Another page was shown meanwhile.
            show(&bench.ctx, PAGE, Vec::new(), |_| Vec::new());
            let shown = bench.draw(PAGE);
            assert!(shown.has("The Windows queue settings of this setup are left out."));
            assert!(shown.has(reason), "{reason} in {:?}", shown.texts);
            // The rest can still be loaded.
            assert!(shown.has("Load into the Settings tab"));
        }
        // An option that this queue does not have.
        bench.page.read_queue = |printer| {
            let mut state = queue_of(printer)?.unwrap();
            state.settings.features[0].options.pop();
            Ok(Some(state))
        };
        show(&bench.ctx, PAGE, Vec::new(), |_| Vec::new());
        assert!(bench.draw(PAGE).has("The Windows queue cannot take them"));
    }

    #[test]
    fn nothing_is_loaded_when_nothing_differs_or_the_window_is_busy() {
        let mut bench = Bench::new(queue_of);
        bench.click("Copy for another printer");
        bench.select_other();
        bench.ready = false;
        assert!(bench.click("Load into the Settings tab").actions.is_empty());
        bench.ready = true;
        bench.settings = {
            let (settings, _) = loaded(&bench.click("Load into the Settings tab"));
            settings
        };
        // The same setup again, for a printer that has it.
        bench.page.loaded = None;
        bench.page.read_queue = |_| queue_of(&printer());
        show(&bench.ctx, PAGE, Vec::new(), |_| Vec::new());
        let shown = bench.draw(PAGE);
        assert!(shown.has("The Settings tab shows these values already."));
        assert!(!shown.has("Load into the Settings tab"));
    }

    #[test]
    fn network_printers_and_the_demo_read_no_queue() {
        let mut bench = Bench::new(|_| panic!("a queue was read"));
        let shown = bench.draw_with(PAGE, |env| env.demo = true);
        assert!(shown.has("Wrongta knows no Windows queue of this printer"));
        let address: net::NetAddress = "192.0.2.1".parse().unwrap();
        bench.printer = Some(address.printer());
        assert!(bench.draw(PAGE).has("Wrongta knows no Windows queue"));
        // Settings that the printer keeps cannot be sent over the network.
        bench.page.loaded = Some(Loaded {
            settings: true,
            groups: vec!["Ethernet"],
            queue: false,
            for_everyone: Vec::new(),
        });
        bench.page.setup = Some(Setup {
            bundle: Bundle::from_app(&App::new("unused")),
            source: "from a file".into(),
            copied_from: None,
        });
        assert!(bench.draw(PAGE).has("connect it by USB once"));
        // Without a printer the page still says what to do.
        bench.printer = None;
        assert!(bench.draw(PAGE).has("Now select the printer"));
        bench.page.setup = None;
        assert!(bench
            .draw(PAGE)
            .has("Select a printer in the list on the left."));
    }

    #[test]
    fn the_page_fits_a_narrow_window() {
        for size in [PAGE, NARROW] {
            let mut bench = Bench::new(queue_of);
            bench.click("Also the Wi-Fi key");
            bench.click("Copy for another printer");
            bench.select_other();
            bench.settings = changed();
            bench.settings.set_text("network_ip", "10.0.0.8").unwrap();
            bench.settings.set_text("wifi_key", "other-pass").unwrap();
            bench.draw(size);
            bench.page.with_addresses = true;
            let shown = bench.draw(size);
            assert_eq!(shown.too_wide(size.x), Vec::<&str>::new());
            for label in [
                "Also the network addresses",
                "Load into the Settings tab",
                "Put this setup away",
                "Copy for another printer",
                "Save setup",
                "Open setup",
            ] {
                assert!(shown.has_whole(label), "{label} at {size}");
            }
        }
    }
}
