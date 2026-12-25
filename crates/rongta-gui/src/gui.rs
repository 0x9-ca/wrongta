//! egui user interface.
//!
//! Device and installation operations run on worker threads (see [`Jobs`]),
//! so the window keeps responding while a printer or the spooler is slow.
//! At most one operation runs per device (plus one enumeration and one
//! Windows installation task at a time), and every outcome is written to
//! the Activity log. Each outcome appears once on the page. Windows queue
//! settings saves use the status line below the tab's buttons. For other
//! operations, failures appear in the error banner at the top of the page
//! and successes appear in a toast.
//!
//! This file has the window itself: its state, the frame around the pages and
//! the start. Every page and every other responsibility has a module of its
//! own below `gui/`, which adds methods to [`RongtaGui`].

mod dashboard;
mod demo;
mod dialogs;
mod fonts;
mod frame;
mod jobs;
#[cfg(test)]
mod layout_tests;
mod log_page;
mod logos;
mod operations;
mod page_host;
mod printers;
mod profile;
mod queue_panel;
mod settings_page;
mod status_page;
mod style;
#[cfg(test)]
mod testing;
mod text_size;
mod tools_page;
mod windows_page;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;

use rongta_app::sim::Sim;
use rongta_app::{default_settings_dir, App, LogEntry, Profile};
use rongta_driver::queues::QueueInfo;
use rongta_settings::Section;
use rongta_usb::NotAllowedPrinter;

use crate::options::Start;

use dialogs::{Confirm, Toast};
pub(crate) use jobs::panic_message;
use jobs::{BackendKind, JobKey, Jobs, RemovalRefresh};
use logos::{logos_unsafe, LogoConfirmation, LogoDraft};
use printers::EditOwner;
use queue_panel::{QueueAccess, QueuePanel, WindowsQueues};
use settings_page::{Part, SaveButtonLayout, SettingsLayout};
use style::apply_style;
use tools_page::ToolState;

/// The program's own name. Wrongta is this project, not Rongta's software:
/// "Rongta" stays only where it names the printers, their driver and other
/// Windows objects.
pub const APP_TITLE: &str = "Wrongta Printer Tool";

/// Set once the window has drawn a frame.
static SHOWN: AtomicBool = AtomicBool::new(false);

/// Whether the window was open in this run, so that an error is not about
/// opening it.
pub fn was_shown() -> bool {
    SHOWN.load(Ordering::Relaxed)
}

pub fn run(start: Start) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_drag_and_drop(true)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title(APP_TITLE),
        // The fonts for other writing systems come from `fonts`.
        system_font_fallback: false,
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(RongtaGui::new(cc, start)))),
    )
    .map_err(|e| e.to_string())
}

/// Render every page once without a window; used by `--self-check` and tests.
pub fn self_check(demo: bool) -> Result<(), String> {
    let ctx = egui::Context::default();
    let mut gui = RongtaGui::headless(demo);
    let draw_frame = |gui: &mut RongtaGui| {
        gui.poll_jobs();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
    };
    let mut confirmation = Some(gui.prepare_logo_check()?);
    for tab in Tab::ALL {
        gui.tab = tab;
        for section in Section::ALL {
            gui.settings_section = section;
            if tab == Tab::Settings && section == Section::Logo {
                gui.pending_logo = confirmation.take();
            }
            gui.settings_queue_tab = false;
            draw_frame(&mut gui);
        }
        // The Windows queue settings tab of the Settings page.
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        draw_frame(&mut gui);
        gui.settings_queue_tab = false;
    }
    for index in 0..gui.pages.len() {
        gui.open_listed_page(index);
        draw_frame(&mut gui);
    }
    // The dialogs. The question about another printer goes away by itself
    // when nothing is unsaved.
    gui.app.dirty = true;
    for confirm in [
        Confirm::SwitchPrinter(String::new(), String::new()),
        Confirm::LoadSettings,
        Confirm::ReplaceExport(PathBuf::new()),
        Confirm::RemoveQueues,
        Confirm::Close,
    ] {
        gui.confirm = Some(confirm);
        draw_frame(&mut gui);
    }
    gui.confirm = None;
    gui.toast("self-check", true);
    gui.poll_jobs();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.toast_area(ui.ctx()));
    output.textures_delta.clear();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

pub struct RongtaGui {
    app: App,
    backend: BackendKind,
    jobs: Jobs,
    tab: Tab,
    settings_section: Section,
    /// Which part of the section the Settings tab shows (Serial or Network
    /// for Communication).
    settings_part: Part,
    /// The Network tab's switch on a printer with Wi-Fi: true shows the
    /// Wi-Fi settings, false the Ethernet settings.
    network_wifi: bool,
    /// The tests' stand-in for a printer model with Wi-Fi (None: the model
    /// decides).
    #[cfg_attr(not(test), allow(dead_code))]
    wifi_override: Option<bool>,
    /// The Settings tab shows the Windows queue settings instead of a
    /// section of the saved settings.
    settings_queue_tab: bool,
    logo_drafts: HashMap<String, LogoDraft>,
    /// Leave the saved logo copies and the logos in the printer alone (see
    /// [`logos_unsafe`]).
    logos_blocked: bool,
    // Keep at most one more drop per printer while its files are being read.
    /// Images that wait for an earlier read, with their width in dots.
    queued_drops: HashMap<String, (Vec<PathBuf>, u32)>,
    pending_logo: Option<LogoConfirmation>,
    /// A configuration group waiting for the user's confirmation.
    pending_group: Option<rongta_settings::ConfigGroup>,
    tools: ToolState,
    toast: Option<Toast>,
    confirm: Option<Confirm>,
    windows_output: String,
    /// Where files go that the user names without a folder: Documents.
    files_dir: Option<PathBuf>,
    ini_path: String,
    /// Include secret settings (Wi-Fi key) in INI exports.
    export_secrets: bool,
    /// Text settings being edited whose current text does not validate:
    /// id -> (text, error). The stored setting keeps its last valid value.
    text_edits: HashMap<&'static str, (String, String)>,
    /// Port whose settings are loaded.
    loaded_port: Option<String>,
    /// Last known port monitor state (`None`: not checked yet).
    #[cfg_attr(not(windows), allow(dead_code))]
    monitor_state: Option<Result<bool, String>>,
    queue_panel: QueuePanel,
    removal_refresh: RemovalRefresh,
    /// The Rongta print queues as Windows listed them at the last refresh
    /// (current names and ports). The printer list names each printer by
    /// these, so a queue renamed in Windows shows its new name after
    /// Refresh.
    windows_queues: Result<Vec<QueueInfo>, String>,
    /// Where the Settings page drew the saved settings and their button
    /// bar in the last frame (`None`: not drawn, e.g. on the Windows queue
    /// settings tab). Kept for the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    settings_layout: Option<SettingsLayout>,
    /// The save buttons drawn in the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    save_buttons: Vec<SaveButtonLayout>,
    /// The Printers heading of the last frame: "Printers", the line and
    /// "Total count: N" (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    printers_heading: Option<[egui::Rect; 3]>,
    /// The settings rows of the last frame: id and whether its control was
    /// enabled (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_rows: Vec<(&'static str, bool)>,
    /// The help column width and whether the controls were stacked under
    /// the help text in the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_columns: Option<(f32, bool)>,
    /// Where the settings area ended and the button bar began in the last
    /// frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_bar_top: Option<f32>,
    /// Whether the shown Settings tab scrolled in the last frame (for the
    /// tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_scrolls: Option<bool>,
    /// The left x of each column of every Current settings section in the
    /// last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    current_settings_columns: Vec<[f32; 3]>,
    /// Each entry of the printer list and the list's width in the last frame
    /// (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    printer_rows: Vec<(egui::Rect, f32)>,
    /// True while the Settings tabs are laid out unseen to measure them:
    /// nothing may start a job then.
    measuring: bool,
    /// The space between the end of the shown tab's settings and the bar in
    /// the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_gap: Option<f32>,
    /// How the settings of Windows print queues are read and written. The
    /// demo has no queues.
    queue_access: Option<Arc<dyn QueueAccess>>,
    /// Counts the printer lists applied. A queue job that started before the
    /// last one has an older list of the queues.
    queues_generation: u64,
    /// The first search for printers has ended.
    searched: bool,
    /// The pages in files of their own.
    pages: Vec<page_host::Entry>,
    /// The page last chosen on a tab with more than one, by its name.
    chosen_pages: HashMap<Tab, &'static str>,
    /// The page that started the print running on a device.
    page_prints: HashMap<JobKey, usize>,
    /// The printer named with `--port`, until the printers are known.
    start_port: Option<String>,
    /// Windows' queues changed while a Refresh was running.
    refresh_again: bool,
    /// The printer that unsaved changes belong to, while it is not connected.
    missing: Option<EditOwner>,
    /// The last status query of the selected printer failed.
    status_failed: bool,
    /// The question in [`Self::confirm`] was drawn already.
    confirm_open: bool,
    /// The user agreed to close the window and lose the unsaved changes.
    close_confirmed: bool,
    /// Whether this program has administrator rights (`None`: unknown).
    elevated: Option<bool>,
    /// Connected printers whose USB ID nobody has allowed yet.
    not_allowed: Vec<NotAllowedPrinter>,
    /// Messages about this start of the program, above every page.
    notices: Vec<String>,
    /// The height of the button bar under the settings in the last frame.
    settings_bar_height: f32,
    /// A profile saved for the selected printer under its other name.
    other_profile: Option<Profile>,
    /// Follow Windows' Text size (off in the headless self-check and tests).
    follow_text_scale: bool,
    /// The text size in whole percent (None until the first frame reads
    /// it), the one applied to the context last, the Windows Text size read
    /// last and when.
    text_size: Option<u32>,
    text_size_applied: Option<u32>,
    windows_text_size: Option<u32>,
    text_scale_read: Option<Instant>,
}

impl RongtaGui {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Start) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        apply_style(&cc.egui_ctx);
        fonts::add_system_fonts(&cc.egui_ctx);
        // The program handles Ctrl+plus, Ctrl+minus and Ctrl+0 itself (the
        // text size rule in docs/ui-readability.md).
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut gui = Self::build(start.demo, Jobs::new(Some(cc.egui_ctx.clone()), false));
        gui.start_port = start.port;
        gui.follow_text_scale = true;
        if let Some(notice) = gui.app.old_profiles_notice() {
            gui.add_notice(notice);
        }
        gui.read_account();
        gui
    }

    /// GUI state without a window; jobs run synchronously.
    pub fn headless(demo: bool) -> Self {
        let mut gui = Self::build(demo, Jobs::new(None, true));
        gui.poll_jobs();
        gui
    }

    fn build(demo: bool, jobs: Jobs) -> Self {
        let files_dir = crate::known_folder::documents();
        let mut gui = RongtaGui {
            app: App::new(default_settings_dir()),
            backend: if demo {
                BackendKind::Demo(Sim::new(demo::FIRST_STATE))
            } else {
                BackendKind::Usb
            },
            jobs,
            tab: Tab::Dashboard,
            settings_section: Section::Base,
            settings_part: Part::All,
            network_wifi: false,
            wifi_override: None,
            settings_queue_tab: false,
            logo_drafts: HashMap::new(),
            // Tests set this themselves, whatever rights they run with.
            logos_blocked: !cfg!(test) && logos_unsafe(),
            queued_drops: HashMap::new(),
            pending_logo: None,
            pending_group: None,
            tools: ToolState::default(),
            toast: None,
            confirm: None,
            windows_output: String::new(),
            // The whole path, so that it can be seen where the file goes.
            ini_path: files_dir.as_ref().map_or_else(String::new, |dir| {
                dir.join("rongta-settings.ini").display().to_string()
            }),
            files_dir,
            export_secrets: false,
            text_edits: HashMap::new(),
            loaded_port: None,
            monitor_state: None,
            queue_panel: QueuePanel::default(),
            removal_refresh: RemovalRefresh::Idle,
            windows_queues: Ok(Vec::new()),
            settings_layout: None,
            save_buttons: Vec::new(),
            printers_heading: None,
            settings_rows: Vec::new(),
            settings_columns: None,
            settings_bar_top: None,
            settings_scrolls: None,
            current_settings_columns: Vec::new(),
            printer_rows: Vec::new(),
            measuring: false,
            settings_gap: None,
            queue_access: (!demo).then(|| Arc::new(WindowsQueues) as Arc<dyn QueueAccess>),
            queues_generation: 0,
            searched: false,
            pages: page_host::pages(),
            chosen_pages: HashMap::new(),
            page_prints: HashMap::new(),
            start_port: None,
            refresh_again: false,
            missing: None,
            status_failed: false,
            confirm_open: false,
            close_confirmed: false,
            elevated: None,
            not_allowed: Vec::new(),
            notices: Vec::new(),
            settings_bar_height: 0.0,
            other_profile: None,
            follow_text_scale: false,
            text_size: None,
            text_size_applied: None,
            windows_text_size: None,
            text_scale_read: None,
        };
        gui.refresh();
        gui
    }
}

impl eframe::App for RongtaGui {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_jobs();
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        // Ending the process now could leave the Print Spooler stopped or a
        // printer waiting for the rest of an image.
        let running = if self.logo_drafts.values().any(|draft| draft.writing.is_some()) {
            Some("Wrongta is still sending logos to the printer. Close the window when the operation has finished.".to_string())
        } else {
            self.jobs
                .blocks_closing()
                .map(|label| format!("{label} is still running. Close the window when it has finished."))
        };
        if let Some(message) = running {
            self.close_confirmed = false;
            self.app.log.push(LogEntry::info(message.clone()));
            self.toast(message, false);
        } else if self.close_confirmed || self.unsaved_work().is_empty() {
            return;
        } else {
            self.confirm = Some(Confirm::Close);
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        // Closing from the taskbar works on a minimised window, which would
        // show neither the message nor the question.
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        SHOWN.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::jobs::{JobOutput, WindowsOutcome};
    use super::settings_page::{settings_tabs, tab_key, HELP_MAX};
    use super::testing::{Tex, demo_gui, draw_once, frame, logo_gui, on_usb_ports, queue_read, rongta_queue, save_png, sized};

    #[test]
    fn every_page_renders_headless() {
        self_check(true).unwrap();

        let (mut gui, _, _) = logo_gui("logo_render");
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(900.0, 560.0));
        let mut output = ctx.run_ui(sized(900.0, 560.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
        let mut labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        });
        assert!(labels.any(|label| label == "Stored logos"));
        assert!(labels.any(|label| label.starts_with("Slot 1") && label.contains("sample.png")));
    }

    #[test]
    fn closing_waits_only_for_jobs_that_must_finish() {
        let mut gui = demo_gui("close_windows");
        let ctx = egui::Context::default();
        for (must_finish, running) in [(true, true), (false, true), (true, false)] {
            let start = if must_finish { Jobs::start_must_finish } else { Jobs::start };
            start(&mut gui.jobs, JobKey::Windows, "Installing Windows printers", || {
                JobOutput::Windows(WindowsOutcome { ok: true, quiet: true, ..Default::default() })
            })
            .unwrap();
            if running {
                // Hold the result back, as if the thread had not finished.
                while gui.jobs.rx.try_recv().is_ok() {}
            }
            gui.toast = None;
            let mut input = sized(900., 560.);
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.events.push(egui::ViewportEvent::Close);
            let mut frame = eframe::Frame::_new_kittest();
            let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut gui, ctx, &mut frame));
            let cancelled = output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .into_iter()
                .flatten()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose));
            assert_eq!(cancelled, must_finish && running);
            assert_eq!(gui.toast.is_some(), cancelled);
            gui.jobs.finished(&JobKey::Windows);
            assert_eq!(gui.jobs.blocks_closing(), None);
        }
    }

    /// The headless self-check at 1920x1080, 3440x1440 and 1920x1080 at 150
    /// percent: every page renders and the settings use the width. With
    /// WRONGTA_SHOTS set (CI), screenshots of the main pages go there.
    #[test]
    fn every_page_renders_at_large_sizes_and_at_150_percent() {
        let shots = std::env::var_os("WRONGTA_SHOTS").map(std::path::PathBuf::from);
        if let Some(dir) = &shots {
            std::fs::create_dir_all(dir).unwrap();
        }
        for (name, w, h, zoom) in [
            ("1920x1080", 1920.0, 1080.0, 1.0),
            ("3440x1440", 3440.0, 1440.0, 1.0),
            ("1920x1080-150pct", 1280.0, 720.0, 1.5),
            ("1031x1365", 1031.0, 1365.0, 1.0),
            ("1077x1340", 1077.0, 1340.0, 1.0),
        ] {
            let mut gui = demo_gui(&format!("shots-{name}"));
            let printers = on_usb_ports(&mut gui);
            let queues = vec![
                rongta_queue("BackCounter", "USB001"),
                rongta_queue("ReceiptPrinter_2", "USB003"),
            ];
            gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
            let printer = gui.app.printers[0].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut confirmation = Some(gui.prepare_logo_check().unwrap());
            let mut textures: HashMap<egui::TextureId, Tex> = HashMap::new();
            for tab in Tab::ALL {
                gui.tab = tab;
                for section in Section::ALL {
                    gui.settings_section = section;
                    if tab == Tab::Settings && section == Section::Logo {
                        gui.pending_logo = confirmation.take();
                    }
                    gui.settings_queue_tab = false;
                    let _ = frame(&ctx, &mut gui, w, h, &mut textures);
                    if tab == Tab::Settings {
                        let (left, stacked) = gui.settings_columns.unwrap();
                        assert!(!stacked, "{name}: stacked");
                        assert!(left >= 400.0 && left <= HELP_MAX + 0.5, "{name}: help column {left}");
                    }
                }
            }
            // The Activity log with one entry of each kind (the colours).
            gui.app.log.push(LogEntry::error("Example error: the printer did not answer"));
            gui.app.log.push(LogEntry::success("Example success"));
            gui.app.log.push(LogEntry::sent("1B 40"));
            gui.app.log.push(LogEntry::received("12"));
            let pages = [
                ("settings-base", Tab::Settings, false, Section::Base, 0),
                ("settings-paper", Tab::Settings, false, Section::Paper, 0),
                ("dashboard", Tab::Dashboard, false, Section::Base, 0),
                ("windows-queue-settings", Tab::Settings, true, Section::Base, 0),
                ("activity", Tab::Log, false, Section::Base, 0),
                ("tools", Tab::Tools, false, Section::Base, 0),
                ("status", Tab::Status, false, Section::Base, 0),
                ("windows-printers", Tab::Windows, false, Section::Base, 0),
                ("settings-heat", Tab::Settings, false, Section::Heat, 0),
                // A printer with a duplicate serial number selected: its
                // amber warning line on the selection fill.
                ("dashboard-duplicate-serial", Tab::Dashboard, false, Section::Base, 1),
            ];
            // The test checks the button bar on every Settings tab.
            let mut pages: Vec<(String, Tab, bool, Section, usize)> = pages
                .into_iter()
                .map(|(page, tab, queue_tab, section, selected)| (page.to_string(), tab, queue_tab, section, selected))
                .collect();
            for (section, part) in settings_tabs() {
                let page = format!("settings-{}", tab_key(section, part));
                if !pages.iter().any(|p| p.0 == page) {
                    pages.push((page, Tab::Settings, false, section, 0));
                }
            }
            for (page, tab, queue_tab, section, selected) in pages {
                if gui.app.selected != Some(selected) {
                    gui.request_select(selected);
                }
                gui.tab = tab;
                gui.settings_queue_tab = queue_tab;
                gui.settings_section = section;
                gui.settings_part = if page.ends_with("-serial") {
                    Part::Serial
                } else if page.ends_with("-network") {
                    Part::Network
                } else {
                    Part::All
                };
                let _ = frame(&ctx, &mut gui, w, h, &mut textures);
                let output = frame(&ctx, &mut gui, w, h, &mut textures);
                if let Some(dir) = &shots {
                    let size = [(w * zoom).round() as usize, (h * zoom).round() as usize];
                    let ppp = output.pixels_per_point;
                    let path = dir.join(format!("{name}-{page}.png"));
                    save_png(&ctx, output.shapes, ppp, size, &textures, &path);
                }
            }
            // The Windows queue settings tab right after a save for every
            // user: the outcome shows once, in the status line, no toast.
            if gui.app.selected != Some(0) {
                gui.request_select(0);
            }
            gui.tab = Tab::Settings;
            gui.settings_queue_tab = true;
            gui.toast = None;
            gui.finish_queue_job(queue_read(&printer, &queues));
            let mut saved = queue_read(&printer, &queues);
            saved.saved = Some("BackCounter".into());
            saved.message = Some((
                "Saved the settings of BackCounter for every user (read back from the queue's default)".into(),
                true,
            ));
            gui.finish_queue_job(saved);
            assert!(gui.toast.is_none(), "{name}: a toast repeats the save");
            let _ = frame(&ctx, &mut gui, w, h, &mut textures);
            let output = frame(&ctx, &mut gui, w, h, &mut textures);
            assert!(gui.toast.is_none(), "{name}: a toast repeats the save");
            if let Some(dir) = &shots {
                let size = [(w * zoom).round() as usize, (h * zoom).round() as usize];
                let path = dir.join(format!("{name}-windows-queue-settings-saved.png"));
                save_png(&ctx, output.shapes, output.pixels_per_point, size, &textures, &path);
            }
        }
    }

    #[test]
    fn the_program_calls_itself_wrongta() {
        assert_eq!(APP_TITLE, "Wrongta Printer Tool");
        assert!(!APP_TITLE.contains("Rongta"));
    }
}
