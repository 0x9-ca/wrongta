//! Pages that live outside `gui.rs`.
//!
//! A page owns its state and draws itself. It cannot reach the window: it
//! reads a [`PageEnv`] and returns [`PageAction`]s, which the window carries
//! out. That keeps every device access, its lock and its log in one place and
//! lets each page be tested without a window or a printer.

// Until the window shows a page, its public items have no caller.
#![allow(dead_code)]

pub(crate) mod codes;
pub(crate) mod copy_setup;
pub(crate) mod documents;
pub(crate) mod image;
pub(crate) mod preview;
pub(crate) mod raw;
pub(crate) mod receipt;
pub(crate) mod report;
pub(crate) mod sheets;
pub(crate) mod text;
pub(crate) mod troubleshoot;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use eframe::egui;
use rongta_driver::models::{dots_for, identify_model, model_for_printer};
use rongta_escpos::guard::{inspect, Policy};
use rongta_settings::PrinterSettings;
use rongta_usb::UsbPrinter;

/// What a page may know about the window in this frame.
pub(crate) struct PageEnv<'a> {
    /// The selected printer.
    pub(crate) printer: Option<&'a UsbPrinter>,
    /// Its name as the printer list shows it, empty without a printer.
    pub(crate) printer_name: &'a str,
    /// A device operation can be started now.
    pub(crate) ready: bool,
    /// The settings of the selected printer, with unsaved edits.
    pub(crate) settings: &'a PrinterSettings,
    /// Printable dots across the paper of this printer.
    pub(crate) width_dots: u16,
    /// Folder of the program's own files.
    pub(crate) settings_dir: &'a Path,
    /// Simulated printers (`--demo`).
    pub(crate) demo: bool,
    /// Run background work inline (self-check and tests).
    pub(crate) synchronous: bool,
}

/// What a page asks the window to do.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PageAction {
    /// Send these bytes to the selected printer as one operation. The page
    /// has already asked whatever [`rongta_escpos::guard`] wants asked.
    Send {
        /// Name of the operation in messages and in the log, "Print receipt".
        label: String,
        data: Vec<u8>,
        /// The data holds a password: keep it out of the log.
        private: bool,
    },
    /// Show a short message; `ok` selects its colour.
    Toast { message: String, ok: bool },
    /// Show an error that stays until it is dismissed.
    Error(String),
    /// Read the printers and queues again.
    Refresh,
    /// Replace the settings on the Settings tab. They are not saved.
    LoadSettings(Box<PrinterSettings>),
    /// Put these Windows queue settings (setting id, option name) into the
    /// queue settings of the selected printer as changes that are not saved.
    LoadQueueSettings(Vec<(&'static str, String)>),
    /// Ask the selected printer for its status, as the Status tab does.
    QueryStatus,
    /// Collect the facts for the support report.
    CreateReport,
    /// Show the page that installs the driver and creates print queues.
    OpenWindowsPage,
}

/// One piece of background work of a page: decoding a picture, reading the
/// print queues. Work that talks to the printer goes through
/// [`PageAction::Send`] or the window's own jobs instead.
pub(crate) struct Worker<T> {
    running: Option<Receiver<Result<T, String>>>,
}

impl<T> Default for Worker<T> {
    fn default() -> Self {
        Worker { running: None }
    }
}

impl<T: Send + 'static> Worker<T> {
    pub(crate) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Run `work` on its own thread, or inline when the environment says so.
    /// Work that is still running is forgotten: its result is not returned.
    pub(crate) fn start(
        &mut self,
        ctx: &egui::Context,
        synchronous: bool,
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let task = move || {
            let result = catch_unwind(AssertUnwindSafe(work))
                .unwrap_or_else(|_| Err("the operation stopped unexpectedly".into()));
            // The receiver is gone when newer work replaced this.
            let _ = tx.send(result);
            ctx.request_repaint();
        };
        self.running = Some(rx);
        if synchronous {
            task();
        } else if let Err(e) = std::thread::Builder::new().name("rongta-page".into()).spawn(task) {
            let (tx, rx) = channel();
            let _ = tx.send(Err(format!("cannot start a thread: {e}")));
            self.running = Some(rx);
        }
    }

    /// The result, once, when the work has finished.
    pub(crate) fn poll(&mut self) -> Option<Result<T, String>> {
        let result = match self.running.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the operation stopped unexpectedly".into()),
        };
        self.running = None;
        Some(result)
    }
}

/// Notices that a page is shown again after another one, so that the page
/// can read again what may have changed meanwhile.
#[derive(Default)]
pub(crate) struct Visits {
    last_pass: Option<u64>,
}

impl Visits {
    /// Call this once each time the page is drawn. True when the page was
    /// not drawn in the pass before this one.
    pub(crate) fn opened(&mut self, ctx: &egui::Context) -> bool {
        let pass = ctx.cumulative_pass_nr();
        let before = self.last_pass.replace(pass);
        before.is_none_or(|before| pass > before + 1)
    }
}

/// From this width on, [`split`] puts the side part beside the controls.
const SIDE_BY_SIDE: f32 = 720.0;

/// Whether [`split`] has room for two columns here.
pub(crate) fn side_by_side(ui: &egui::Ui) -> bool {
    ui.available_width() >= SIDE_BY_SIDE
}

/// Lay out a page: the controls and a side part, usually the preview. In a
/// wide area they stand side by side and scroll on their own. In a narrow one,
/// or at a large text size, the side part follows under the controls and both
/// scroll together.
pub(crate) fn split<S>(
    ui: &mut egui::Ui,
    page: &str,
    state: &mut S,
    controls: impl FnOnce(&mut egui::Ui, &mut S),
    side: impl FnOnce(&mut egui::Ui, &mut S),
) {
    const GAP: f32 = 16.0;
    // The scroll bar lies over this margin and not over the controls.
    let margin = egui::Margin { right: 12, ..egui::Margin::ZERO };
    let scroll = |ui: &mut egui::Ui, part: &str, contents: &mut dyn FnMut(&mut egui::Ui)| {
        egui::ScrollArea::vertical().id_salt((page, part)).auto_shrink([false, false]).show(
            ui,
            |ui| egui::Frame::new().inner_margin(margin).show(ui, |ui| contents(ui)),
        );
    };
    let (mut controls, mut side) = (Some(controls), Some(side));
    let room = ui.available_rect_before_wrap();
    if !side_by_side(ui) {
        scroll(ui, "page", &mut |ui| {
            if let Some(controls) = controls.take() {
                controls(ui, state);
            }
            ui.add_space(GAP);
            if let Some(side) = side.take() {
                side(ui, state);
            }
        });
        return;
    }
    let (left, right) = room.split_left_right_at_fraction(0.55);
    let left = left.with_max_x(left.max.x - GAP);
    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
        scroll(ui, "controls", &mut |ui| {
            if let Some(controls) = controls.take() {
                controls(ui, state);
            }
        });
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
        scroll(ui, "side", &mut |ui| {
            if let Some(side) = side.take() {
                side(ui, state);
            }
        });
    });
}

/// A control with its name in front. In a wrapping row both move to the next
/// line together, and a screen reader reads the name with the control.
pub(crate) fn labelled(
    ui: &mut egui::Ui,
    name: &str,
    control: impl FnOnce(&mut egui::Ui) -> egui::Response,
) -> egui::Response {
    // A row that wraps does not know the width of what comes next, so this
    // remembers it from the last time.
    let id = ui.scope_id().with(("labelled", name));
    let last: Option<f32> = ui.data(|d| d.get_temp(id));
    let in_line = ui.cursor().min.x > ui.max_rect().min.x + 1.0;
    if in_line && last.is_some_and(|w| w > ui.available_size_before_wrap().x) {
        ui.end_row();
    }
    let shown = ui.horizontal(|ui| {
        let label = ui.label(name);
        control(ui).labelled_by(label.id)
    });
    let width = shown.response.rect.width();
    if last.is_none_or(|w| (w - width).abs() > 0.5) {
        ui.data_mut(|d| d.insert_temp(id, width));
        ui.ctx().request_discard("a control has a new width");
    }
    shown.inner
}

/// A drop-down list with its name in front.
pub(crate) fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut T,
    options: &[(T, &str)],
) -> egui::Response {
    let shown = options.iter().find(|(v, _)| v == value).map_or("", |(_, text)| *text);
    labelled(ui, name, |ui| {
        let mut changed = false;
        let mut response = egui::ComboBox::from_id_salt(name)
            .selected_text(shown)
            // Room for a list without scrolling where the window has it.
            .height(ui.ctx().content_rect().height() * 0.45)
            .show_ui(ui, |ui| {
                for (option, text) in options {
                    changed |= ui.selectable_value(value, *option, *text).changed();
                }
            })
            .response;
        if changed {
            response.mark_changed();
        }
        response
    })
}

/// The main button of a page, in the look of the window's save buttons.
pub(crate) fn main_button(ui: &egui::Ui, text: &str) -> egui::Button<'static> {
    let text = egui::RichText::new(text).strong().color(egui::Color32::WHITE);
    egui::Button::new(text).fill(ui.visuals().selection.bg_fill)
}

/// Add a button that sends something to the printer. It is off while the
/// printer cannot take it or the page has a `problem`, and says why. True when
/// it was pressed.
pub(crate) fn send_button(
    ui: &mut egui::Ui,
    env: &PageEnv,
    button: egui::Button<'_>,
    problem: Option<&str>,
) -> bool {
    let reason = match problem {
        _ if env.printer.is_none() => "Select a printer in the list first.",
        _ if !env.ready => "The printer is busy with another operation.",
        Some(problem) => problem,
        None => "",
    };
    ui.add_enabled(reason.is_empty(), button).on_disabled_hover_text(reason).clicked()
}

/// A path as the user typed or pasted it, without the quotes that Explorer's
/// "Copy as path" puts around it.
pub(crate) fn typed_path(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text).trim()
}

/// Take the files dropped on the window. Only the page that is shown may
/// call this.
pub(crate) fn dropped_files(ui: &egui::Ui) -> Vec<PathBuf> {
    let files = ui
        .ctx()
        .input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
    files.iter().map(|file| file.path().to_path_buf()).collect()
}

/// Dots per inch of the print head. 203 for an unknown printer.
pub(crate) fn dpi(printer: Option<&UsbPrinter>) -> u32 {
    printer.map_or(203, |printer| model_for_printer(printer).dpi)
}

/// Printable dots across the paper, for [`PageEnv::width_dots`]: the paper
/// width of the settings with the resolution of the printer's model. 80 mm
/// paper has 576 dots, but only 512 in a model with 180 dpi.
pub(crate) fn printable_dots(printer: Option<&UsbPrinter>, settings: &PrinterSettings) -> u16 {
    let dots = dots_for(settings.get_u32("paper_width"), dpi(printer));
    u16::try_from(dots).unwrap_or(u16::MAX)
}

/// Tell the user when the settings name another paper than the printer's
/// model takes. Pictures and lines would be too wide or too narrow then.
pub(crate) fn paper_remark(env: &PageEnv<'_>) -> Option<String> {
    let model = identify_model(env.printer?)?;
    let set = env.settings.get_u32("paper_width");
    (model.paper_width_mm != set).then(|| {
        format!(
            "This printer is a model for {} mm paper, but its settings say {set} mm. Check the \
             paper width on the Settings tab before you print.",
            model.paper_width_mm
        )
    })
}

/// Whether this program must leave the user's files alone. The designs and
/// the logo copies are in a folder that every program of the user can change.
/// While this program has administrator rights and the others do not, one of
/// them could redirect the folder and have other files read or changed.
#[cfg(windows)]
pub(crate) fn user_files_blocked() -> bool {
    rongta_app::elevate::shares_profile_with_unelevated().unwrap_or(true)
}

#[cfg(not(windows))]
pub(crate) fn user_files_blocked() -> bool {
    false
}

/// Check data that a page built itself. It has no reason to hold a command
/// that needs a question, so anything of that kind is an error. The text in
/// `Ok` is a remark for the user.
pub(crate) fn check_print(data: &[u8]) -> Result<Option<String>, String> {
    let report = inspect(data);
    match report.policy() {
        Policy::Send => Ok(None),
        Policy::Warn => Ok(Some(format!(
            "Some bytes of the pictures or codes equal printer commands ({} found). If the \
             printer does something odd while it prints this, change the size or the brightness \
             of the picture a little.",
            report.findings().len() + report.omitted()
        ))),
        policy @ (Policy::Confirm | Policy::Refuse) => {
            let finding = report.with_policy(policy).next();
            Err(finding.map_or_else(String::new, |f| format!("This cannot be printed: {f}")))
        }
    }
}

#[cfg(test)]
pub(crate) mod testing {
    //! Helpers for the tests of the pages.

    use super::*;

    /// A widget as a screen reader gets it.
    #[derive(Debug, Clone)]
    pub(crate) struct Widget {
        pub(crate) role: egui::Role,
        /// Its text or, for a control with a label in front, that label.
        pub(crate) name: String,
        pub(crate) value: String,
        pub(crate) rect: egui::Rect,
        pub(crate) enabled: bool,
    }

    /// Uses a page like a person does: finds widgets by name, clicks and
    /// types. The window is as tall as needed, so nothing has to be scrolled.
    pub(crate) struct User {
        pub(crate) ctx: egui::Context,
        pub(crate) size: egui::Vec2,
    }

    impl User {
        pub(crate) fn new(width: f32, height: f32) -> Self {
            use egui::{FontFamily, FontId, TextStyle};
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            // The sizes of the window (docs/ui-readability.md), larger than
            // those of egui.
            ctx.all_styles_mut(|style| {
                for (name, size) in [
                    (TextStyle::Small, 12.0),
                    (TextStyle::Body, 14.0),
                    (TextStyle::Button, 14.0),
                    (TextStyle::Heading, 20.0),
                ] {
                    style.text_styles.insert(name, FontId::new(size, FontFamily::Proportional));
                }
                style.spacing.item_spacing = egui::vec2(8.0, 6.0);
            });
            User { ctx, size: egui::vec2(width, height) }
        }

        /// Draw one frame. Unlike [`draw`], this keeps the actions of every
        /// pass: input arrives in the first one only.
        pub(crate) fn frame(
            &self,
            mut input: egui::RawInput,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) -> (Vec<PageAction>, Vec<Widget>) {
            input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size));
            let mut actions = Vec::new();
            let mut output = self.ctx.run_ui(input, |ui| actions.extend(page(ui)));
            output.textures_delta.clear();
            let update = output.platform_output.accesskit_update.expect("accesskit is on");
            let text = |node: &egui::accesskit::Node| {
                node.label().or(node.value()).unwrap_or_default().to_string()
            };
            let widgets = update.nodes.iter().filter_map(|(_, node)| {
                // The lines inside a text are no widgets.
                let bounds = node.bounds().filter(|_| node.role() != egui::Role::TextRun)?;
                let labels: Vec<String> = node
                    .labelled_by()
                    .iter()
                    .filter_map(|id| update.nodes.iter().find(|(other, _)| other == id))
                    .map(|(_, label)| text(label))
                    .collect();
                let name = if labels.is_empty() { text(node) } else { labels.join(" ") };
                Some(Widget {
                    role: node.role(),
                    name,
                    value: node.value().unwrap_or_default().to_string(),
                    rect: egui::Rect::from_min_max(
                        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                    ),
                    enabled: !node.is_disabled(),
                })
            });
            (actions, widgets.collect())
        }

        /// What the page shows now.
        pub(crate) fn look(
            &self,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) -> Vec<Widget> {
            self.frame(egui::RawInput::default(), page).1
        }

        /// The control with this name; labels only if there is no control.
        pub(crate) fn find(
            &self,
            name: &str,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) -> Option<Widget> {
            let mut widgets = self.look(page);
            widgets.retain(|w| w.name == name);
            let control = widgets.iter().position(|w| w.role != egui::Role::Label);
            (!widgets.is_empty()).then(|| widgets.swap_remove(control.unwrap_or(0)))
        }

        /// Click the control with this name, which has to be there and on.
        pub(crate) fn click(
            &self,
            name: &str,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) -> Vec<PageAction> {
            let Some(widget) = self.find(name, page) else {
                let names: Vec<String> = self.look(page).into_iter().map(|w| w.name).collect();
                panic!("there is no {name:?} in {names:?}");
            };
            assert!(widget.enabled, "{name:?} is off");
            let pos = widget.rect.center();
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
            assert!(window.contains(pos), "{name:?} is outside the window at {pos}");
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let mut actions = Vec::new();
            for events in [
                vec![egui::Event::PointerMoved(pos)],
                vec![button(true)],
                vec![button(false)],
                vec![egui::Event::PointerGone],
            ] {
                let input = egui::RawInput { events, ..Default::default() };
                actions.extend(self.frame(input, page).0);
            }
            actions
        }

        /// Replace the text of the field with this name.
        pub(crate) fn fill(
            &self,
            name: &str,
            text: &str,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) {
            self.click(name, page);
            let modifiers = egui::Modifiers::COMMAND;
            let select_all = egui::Event::Key {
                key: egui::Key::A,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            };
            let input = egui::RawInput { events: vec![select_all], ..Default::default() };
            self.frame(input, page);
            // Pasting nothing would leave the old text.
            let change = if text.is_empty() {
                egui::Event::Key {
                    key: egui::Key::Delete,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }
            } else {
                egui::Event::Paste(text.into())
            };
            self.frame(egui::RawInput { events: vec![change], ..Default::default() }, page);
        }

        /// Open the drop-down list `name` and take `option`.
        pub(crate) fn choose(
            &self,
            name: &str,
            option: &str,
            page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
        ) {
            self.click(name, page);
            self.click(option, page);
        }
    }

    /// A printer and the rest of an environment in which everything can be
    /// sent.
    pub(crate) struct Fixture {
        pub(crate) printer: UsbPrinter,
        pub(crate) settings: PrinterSettings,
        pub(crate) width_dots: u16,
    }

    impl Default for Fixture {
        fn default() -> Self {
            Fixture {
                printer: rongta_app::sim::demo_printers().swap_remove(0),
                settings: PrinterSettings::default(),
                width_dots: 576,
            }
        }
    }

    impl Fixture {
        pub(crate) fn env(&self) -> PageEnv<'_> {
            PageEnv {
                printer: Some(&self.printer),
                printer_name: "Demo printer",
                ready: true,
                settings: &self.settings,
                width_dots: self.width_dots,
                settings_dir: Path::new("."),
                demo: true,
                synchronous: true,
            }
        }
    }

    /// The bytes of the only action, which has to be a print.
    pub(crate) fn sent(actions: &[PageAction]) -> (&str, &[u8], bool) {
        match actions {
            [PageAction::Send { label, data, private }] => (label, data, *private),
            other => panic!("expected one print, got {other:?}"),
        }
    }

    /// Every control of the page lies inside the width of the window at the
    /// sizes the page has to work with: a wide window, an area of 620 points,
    /// and that area with the text twice as large. What is below the lower
    /// edge can be scrolled to, what is beside the right one cannot.
    pub(crate) fn assert_nothing_is_cut_off(
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) {
        for width in [1100.0, 720.0, 620.0, 310.0] {
            let user = User::new(width, 560.0);
            user.look(page);
            let widgets = user.look(page);
            assert!(widgets.iter().any(|w| w.role == egui::Role::Button));
            for w in widgets {
                assert!(
                    w.rect.min.x >= -0.5 && w.rect.max.x <= width + 0.5,
                    "{:?} {:?} takes {:?} of {width}",
                    w.role,
                    w.name,
                    w.rect.x_range(),
                );
            }
        }
    }

    /// Demo printer of a model, with the serial number `S1`.
    pub(crate) fn printer(model: &str) -> UsbPrinter {
        let path = format!(r"\\?\usb#vid_0fe6&pid_811e#S1#{model}");
        let id = rongta_usb::Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};"));
        let mut printer = UsbPrinter::new(path, "S1".into(), 0x0FE6, 0x811E, Some(&id));
        printer.usb_port = Some("USB001".into());
        printer
    }

    /// A folder for the files of one test, deleted at its end.
    pub(crate) struct TestDir(PathBuf);

    impl TestDir {
        /// `tag` must be unique among the tests of the program.
        pub(crate) fn new(tag: &str) -> Self {
            let name = format!("wrongta-pages-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            TestDir(dir)
        }

        pub(crate) fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A file dropped on the window.
    #[derive(Debug)]
    struct Dropped(PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the pages use the path")
        }
    }

    /// The input of a frame in which `files` are dropped on the window.
    pub(crate) fn dropped(files: &[&Path]) -> egui::RawInput {
        egui::RawInput {
            dropped_files: files
                .iter()
                .map(|file| std::sync::Arc::new(Dropped(file.to_path_buf())) as _)
                .collect(),
            ..Default::default()
        }
    }

    /// Draw `page` once in a window of `size` and return what it asked for.
    pub(crate) fn draw(
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
        mut page: impl FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Vec<PageAction> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        // egui may draw a frame twice; only the last pass counts.
        let mut output = ctx.run_ui(input, |ui| actions = page(ui));
        // Nothing draws here, and egui wants that said.
        output.textures_delta.clear();
        actions
    }

    /// A window that shows `printer` and has nothing else to do.
    pub(crate) fn env<'a>(
        printer: Option<&'a UsbPrinter>,
        settings: &'a PrinterSettings,
    ) -> PageEnv<'a> {
        PageEnv {
            printer,
            printer_name: printer.map_or("", |_| "Kitchen"),
            ready: printer.is_some(),
            settings,
            width_dots: 576,
            settings_dir: Path::new("unused"),
            demo: false,
            synchronous: true,
        }
    }

    /// What one drawing of a page showed and asked for.
    #[derive(Default)]
    pub(crate) struct Shown {
        pub(crate) actions: Vec<PageAction>,
        /// Every text with its place.
        pub(crate) texts: Vec<(String, egui::Rect)>,
        /// Text put on the clipboard.
        pub(crate) copied: Vec<String>,
    }

    impl Shown {
        /// Part of a text, or a whole one.
        pub(crate) fn has(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown.contains(text))
        }

        /// A whole text, for example the one on a button.
        pub(crate) fn has_whole(&self, text: &str) -> bool {
            self.texts.iter().any(|(shown, _)| shown == text)
        }

        /// Texts that do not fit a page of this width.
        pub(crate) fn too_wide(&self, width: f32) -> Vec<&str> {
            self.texts
                .iter()
                .filter(|(_, rect)| rect.left() < 0.0 || rect.right() > width)
                .map(|(text, _)| text.as_str())
                .collect()
        }
    }

    /// [`draw`], with everything the page showed.
    pub(crate) fn show(
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<egui::Event>,
        mut page: impl FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Shown {
        fn collect(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, texts)),
                egui::Shape::Text(text) => {
                    texts.push((text.galley.text().to_string(), text.visual_bounding_rect()));
                }
                _ => {}
            }
        }
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let mut shown = Shown::default();
        // The window carries out what each pass asks for.
        let mut output = ctx.run_ui(input, |ui| shown.actions.extend(page(ui)));
        output.textures_delta.clear();
        for shape in &output.shapes {
            collect(&shape.shape, &mut shown.texts);
        }
        for command in output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                shown.copied.push(text);
            }
        }
        shown
    }

    /// Click on the first text that is exactly `label`.
    pub(crate) fn click(
        ctx: &egui::Context,
        size: egui::Vec2,
        label: &str,
        mut page: impl FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Shown {
        // A dialog finds its place in the second drawing.
        show(ctx, size, Vec::new(), &mut page);
        let before = show(ctx, size, Vec::new(), &mut page);
        let (_, rect) = before
            .texts
            .iter()
            .find(|(text, _)| text == label)
            .unwrap_or_else(|| panic!("no {label:?} in {:?}", before.texts));
        let pos = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let down = vec![egui::Event::PointerMoved(pos), button(true)];
        show(ctx, size, down, &mut page);
        show(ctx, size, vec![button(false)], &mut page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_returns_its_result_once_and_survives_a_panic() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        assert!(worker.poll().is_none());
        worker.start(&ctx, true, || Ok(5));
        assert!(worker.is_running());
        assert_eq!(worker.poll(), Some(Ok(5)));
        assert!(!worker.is_running());
        assert!(worker.poll().is_none());
        worker.start(&ctx, false, || Err::<i32, _>("no".to_string()));
        let result = loop {
            if let Some(result) = worker.poll() {
                break result;
            }
            std::thread::yield_now();
        };
        assert_eq!(result, Err("no".into()));
    }

    #[test]
    fn a_page_notices_that_it_is_opened_again() {
        let ctx = egui::Context::default();
        let mut visits = Visits::default();
        let mut opened = Vec::new();
        for visible in [true, true, false, true, true] {
            testing::draw(&ctx, egui::vec2(100.0, 100.0), Vec::new(), |ui| {
                if visible {
                    opened.push(visits.opened(ui.ctx()));
                }
                Vec::new()
            });
        }
        assert_eq!(opened, [true, false, true, false]);
    }

    #[test]
    fn a_pasted_path_loses_its_quotes() {
        assert_eq!(typed_path(" \"C:\\My files\\a.bin\" "), "C:\\My files\\a.bin");
        assert_eq!(typed_path("/tmp/a.bin\n"), "/tmp/a.bin");
        assert_eq!(typed_path("\"open"), "\"open");
        assert_eq!(typed_path("\""), "\"");
    }

    /// The row wraps before a control that no longer fits, and a control that
    /// is wider than the whole row does not leave an empty row.
    #[test]
    fn a_name_and_its_control_wrap_together() {
        let user = testing::User::new(260.0, 400.0);
        let (mut a, mut b) = (0, 0);
        let mut page = |ui: &mut egui::Ui| {
            ui.horizontal_wrapped(|ui| {
                choice(ui, "First", &mut a, &[(0, "one")]);
                choice(ui, "Second", &mut b, &[(0, "one"), (1, "two")]);
            });
            Vec::new()
        };
        let first = user.find("First", &mut page).unwrap();
        let second = user.find("Second", &mut page).unwrap();
        assert!(second.rect.min.y >= first.rect.max.y, "{first:?} {second:?}");
        assert!(second.rect.max.x <= 260.0, "{second:?}");
        assert!(second.rect.min.y - first.rect.max.y < 20.0, "{first:?} {second:?}");
        user.choose("Second", "two", &mut page);
        assert_eq!(b, 1);
    }

    #[test]
    fn the_print_width_follows_the_paper_and_the_model() {
        let mut settings = PrinterSettings::default();
        let rp332 = testing::printer("80Series2");
        assert_eq!(printable_dots(None, &settings), 576);
        assert_eq!(printable_dots(Some(&rp332), &settings), 576);
        assert_eq!(printable_dots(Some(&testing::printer("RP807")), &settings), 512);
        for (mm, dots) in [(58, 384), (76, 512), (80, 576)] {
            settings.set("paper_width", rongta_settings::SettingValue::Number(mm)).unwrap();
            assert_eq!(printable_dots(Some(&rp332), &settings), dots);
            assert_eq!(Some(dots), rongta_settings::paper_width_dots(mm));
        }
    }

    #[test]
    fn other_paper_than_the_model_takes_is_mentioned() {
        let remark = |model: &str| {
            let printer = testing::printer(model);
            let fixture = testing::Fixture { printer, ..Default::default() };
            paper_remark(&fixture.env())
        };
        assert_eq!(remark("80Series2"), None);
        assert_eq!(remark("Something else"), None);
        let text = remark("RP58").unwrap();
        assert!(text.contains("58 mm paper") && text.contains("80 mm"), "{text}");
    }

    #[test]
    fn a_page_cannot_send_what_needs_a_question() {
        assert_eq!(check_print(b"\x1B@Hello\n"), Ok(None));
        // A picture whose dots equal DLE DC4, one that opens a drawer.
        let picture = b"\x1Dv0\x00\x05\x00\x01\x00\x10\x14\x01\x00\x01";
        assert!(check_print(picture).unwrap().unwrap().contains("(1 found)"));
        for refused in [&b"\x1Fw\x01"[..], b"\x1Dv0\x00\x05", b"\x10\x14\x01\x00\x01"] {
            assert!(check_print(refused).unwrap_err().contains("cannot be printed"));
        }
    }

    #[test]
    fn newer_work_replaces_older_work() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        worker.start(&ctx, true, || Ok(1));
        worker.start(&ctx, true, || Ok(2));
        assert_eq!(worker.poll(), Some(Ok(2)));
        assert!(worker.poll().is_none());
    }
}
