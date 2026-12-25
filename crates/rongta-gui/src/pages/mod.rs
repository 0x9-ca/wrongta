//! Pages that live outside `gui.rs`.
//!
//! A page owns its state and draws itself. It cannot reach the window: it
//! reads a [`PageEnv`] and returns [`PageAction`]s, which the window carries
//! out. That keeps every device access, its lock and its log in one place and
//! lets each page be tested without a window or a printer.

pub(crate) mod codes;
pub(crate) mod copy_setup;
pub(crate) mod documents;
pub(crate) mod files;
pub(crate) mod hardware;
pub(crate) mod image;
pub(crate) mod preview;
pub(crate) mod raw;
pub(crate) mod receipt;
pub(crate) mod report;
pub(crate) mod sheets;
#[cfg(test)]
pub(crate) mod testing;
pub(crate) mod text;
pub(crate) mod troubleshoot;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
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
    /// The user's Documents folder: a file name without a folder belongs
    /// there.
    pub(crate) files_dir: Option<&'a Path>,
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
    /// Replace the printer settings shown. They are not saved.
    LoadSettings(Box<PrinterSettings>),
    /// Put these Windows queue settings (setting id, option name) into the
    /// queue settings of the selected printer as changes that are not saved.
    LoadQueueSettings(Vec<(&'static str, String)>),
    /// Ask the selected printer for its status, as the page "Printer status" does.
    QueryStatus,
    /// Collect the facts for the support report.
    CreateReport,
    /// Show the page that installs the driver and creates print queues.
    OpenWindowsPage,
    /// Show the printer settings, or those of the Windows queue.
    OpenSettings { queue: bool },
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
        } else if let Err(e) = std::thread::Builder::new()
            .name("rongta-page".into())
            .spawn(task)
        {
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
fn side_by_side(ui: &egui::Ui) -> bool {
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
    let room = ui.available_rect_before_wrap();
    if !side_by_side(ui) {
        scroll(ui, (page, "page"), |ui| {
            controls(ui, state);
            ui.add_space(GAP);
            side(ui, state);
        });
        return;
    }
    let (left, right) = room.split_left_right_at_fraction(0.55);
    let left = left.with_max_x(left.max.x - GAP);
    ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| {
        scroll(ui, (page, "controls"), |ui| controls(ui, state));
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(right), |ui| {
        scroll(ui, (page, "side"), |ui| side(ui, state));
    });
}

/// Widest text of [`column`]. Longer lines are hard to read.
const COLUMN_MAX: f32 = 800.0;

/// Lay out a page that needs one column only. It scrolls.
pub(crate) fn column<R>(ui: &mut egui::Ui, page: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    scroll(ui, (page, "column"), |ui| {
        ui.set_max_width(ui.available_width().min(COLUMN_MAX));
        add(ui)
    })
}

fn scroll<R>(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    // The scroll bar lies over this margin and not over the controls.
    let margin = egui::Margin {
        right: 12,
        ..egui::Margin::ZERO
    };
    egui::ScrollArea::vertical()
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::new()
                .inner_margin(margin)
                .show(ui, contents)
                .inner
        })
        .inner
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
    let shown = options
        .iter()
        .find(|(v, _)| v == value)
        .map_or("", |(_, text)| *text);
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
    let text = egui::RichText::new(text)
        .strong()
        .color(egui::Color32::WHITE);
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
    ui.add_enabled(reason.is_empty(), button)
        .on_disabled_hover_text(reason)
        .clicked()
}

/// Ask over the window before a page does something. `add` draws the text.
pub(crate) fn ask(
    ctx: &egui::Context,
    title: &str,
    yes: &str,
    no: &str,
    add: impl FnOnce(&mut egui::Ui),
) -> Option<bool> {
    let answer = question(ctx, "page", title, &[(yes, (), true)], no, add)?;
    Some(answer.is_some())
}

/// Draw a question over the window until it is answered: a button for each
/// answer, with whether it can be given now, and `no` behind them. The
/// keyboard starts on `no`, which changes nothing and gives `Some(None)`.
pub(crate) fn question<T: Copy>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    answers: &[(&str, T, bool)],
    no: &str,
    add: impl FnOnce(&mut egui::Ui),
) -> Option<Option<T>> {
    let id = egui::Id::unique(("question", id));
    let pass = ctx.cumulative_pass_nr();
    let last: Option<u64> = ctx.data_mut(|data| {
        let last = data.get_temp(id);
        data.insert_temp(id, pass);
        last
    });
    let opened = last.is_none_or(|last| pass > last + 1);
    let window = ctx.content_rect().size();
    let mut answer = None;
    let response = egui::Modal::new(id).show(ctx, |ui| {
        ui.set_max_width((window.x - 80.0).clamp(160.0, 520.0));
        // Without this the text gets no more room than the question before it
        // needed, because egui remembers the size of the window.
        ui.set_max_height(window.y);
        ui.heading(title);
        // The buttons stay in the window however long the text is.
        egui::ScrollArea::vertical()
            .id_salt("question text")
            .max_height((window.y - 190.0).max(60.0))
            .show(ui, add);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for (label, value, enabled) in answers {
                let button = egui::Button::new(*label);
                if ui.add_enabled(*enabled, button).clicked() {
                    answer = Some(Some(*value));
                }
            }
            let no = ui.button(no);
            if opened {
                no.request_focus();
            }
            if no.clicked() {
                answer = Some(None);
            }
        });
    });
    answer.or_else(|| response.should_close().then_some(None))
}

/// A message of a library with a capital letter and a full stop.
pub(crate) fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).chain(['.']).collect()
}

/// "1 queue" or "2 queues".
pub(crate) fn counted(count: usize, noun: &str) -> String {
    let end = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{end}")
}

/// Dots per inch of the print head. 203 for an unknown printer.
pub(crate) fn dpi(printer: Option<&UsbPrinter>) -> u32 {
    printer.map_or(203, |printer| model_for_printer(printer).dpi)
}

/// Printable dots across the paper: the paper width of the settings with the
/// resolution of the printer's model. 80 mm paper has 576 dots, but only 512
/// in a model with 180 dpi.
pub(crate) fn printable_dots(printer: Option<&UsbPrinter>, settings: &PrinterSettings) -> u16 {
    let dots = dots_for(settings.get_u32("paper_width"), dpi(printer));
    u16::try_from(dots).unwrap_or(u16::MAX)
}

/// Print `data`. With the text of a Wi-Fi code in it, it stays out of the
/// log, wherever on a page the text was typed.
pub(crate) fn send(label: &str, data: Vec<u8>) -> PageAction {
    const WIFI: &[u8] = b"WIFI:";
    let mut parts = data.windows(WIFI.len());
    PageAction::Send {
        label: label.into(),
        private: parts.any(|part| part.eq_ignore_ascii_case(WIFI)),
        data,
    }
}

/// The top of a page that prints: its name and, when the settings do not fit
/// the printer, what to check first.
pub(crate) fn page_head(ui: &mut egui::Ui, env: &PageEnv<'_>, name: &str) {
    ui.heading(name);
    if let Some(remark) = paper_remark(env) {
        warn(ui, remark);
    }
}

/// Under the button that prints something for which no test on a real printer
/// is recorded. `what` is a plural.
pub(crate) fn untested(ui: &mut egui::Ui, what: &str) {
    hint(
        ui,
        format!("{what} have not been tested on the RP332. Check the first printout."),
    );
}

/// Help for the control above it.
pub(crate) fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text).weak());
}

/// What the user should know before going on, or what is still missing.
pub(crate) fn warn(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.colored_label(ui.visuals().warn_fg_color, text.into());
}

/// Something that failed.
pub(crate) fn fail(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.colored_label(ui.visuals().error_fg_color, text.into());
}

/// Tell the user when the settings name another paper than the printer's
/// model takes. Pictures and lines would be too wide or too narrow then.
fn paper_remark(env: &PageEnv<'_>) -> Option<String> {
    let model = identify_model(env.printer?)?;
    let set = env.settings.get_u32("paper_width");
    (model.paper_width_mm != set).then(|| {
        format!(
            "This printer is a model for {} mm paper, but its settings say {set} mm. Check the \
             paper width in the printer settings before you print.",
            model.paper_width_mm
        )
    })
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
            testing::show(&ctx, egui::vec2(100.0, 100.0), Vec::new(), |ui| {
                if visible {
                    opened.push(visits.opened(ui.ctx()));
                }
                Vec::new()
            });
        }
        assert_eq!(opened, [true, false, true, false]);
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
        assert!(
            second.rect.min.y >= first.rect.max.y,
            "{first:?} {second:?}"
        );
        assert!(second.rect.max.x <= 260.0, "{second:?}");
        assert!(
            second.rect.min.y - first.rect.max.y < 20.0,
            "{first:?} {second:?}"
        );
        user.choose("Second", "two", &mut page);
        assert_eq!(b, 1);
    }

    /// A long question after a short one was as low as the short one.
    #[test]
    fn a_question_has_room_for_its_own_text() {
        let user = testing::User::new(900.0, 560.0);
        let draw = |lines: usize| {
            let mut page = |ui: &mut egui::Ui| {
                question(ui.ctx(), "test", "Title", &[("Yes", (), true)], "No", |ui| {
                    for i in 0..lines {
                        ui.label(format!("line {i}"));
                    }
                });
                Vec::new()
            };
            for _ in 0..2 {
                user.look(&mut page);
            }
            let mut find = |name: &str| user.find(name, &mut page).unwrap().rect;
            (find(&format!("line {}", lines - 1)), find("Yes"))
        };
        let (_, short) = draw(1);
        for _ in 0..2 {
            let (last, yes) = draw(12);
            assert!(last.max.y <= yes.min.y, "{last:?} {yes:?}");
            assert_eq!(draw(1).1, short);
        }
    }

    #[test]
    fn the_print_width_follows_the_paper_and_the_model() {
        let mut settings = PrinterSettings::default();
        let rp332 = testing::printer("80Series2");
        assert_eq!(printable_dots(None, &settings), 576);
        assert_eq!(printable_dots(Some(&rp332), &settings), 576);
        assert_eq!(
            printable_dots(Some(&testing::printer("RP807")), &settings),
            512
        );
        for (mm, dots) in [(58, 384), (76, 512), (80, 576)] {
            settings
                .set("paper_width", rongta_settings::SettingValue::Number(mm))
                .unwrap();
            assert_eq!(printable_dots(Some(&rp332), &settings), dots);
            assert_eq!(Some(dots), rongta_settings::paper_width_dots(mm));
        }
    }

    #[test]
    fn other_paper_than_the_model_takes_is_mentioned() {
        let remark = |model: &str| {
            let printer = testing::printer(model);
            let fixture = testing::Fixture {
                printer,
                ..Default::default()
            };
            paper_remark(&fixture.env())
        };
        assert_eq!(remark("80Series2"), None);
        assert_eq!(remark("Something else"), None);
        let text = remark("RP58").unwrap();
        assert!(
            text.contains("58 mm paper") && text.contains("80 mm"),
            "{text}"
        );
    }

    #[test]
    fn a_page_cannot_send_what_needs_a_question() {
        assert_eq!(check_print(b"\x1B@Hello\n"), Ok(None));
        // A picture whose dots equal DLE DC4, one that opens a drawer.
        let picture = b"\x1Dv0\x00\x05\x00\x01\x00\x10\x14\x01\x00\x01";
        assert!(check_print(picture).unwrap().unwrap().contains("(1 found)"));
        for refused in [
            &b"\x1Fw\x01"[..],
            b"\x1Dv0\x00\x05",
            b"\x10\x14\x01\x00\x01",
        ] {
            assert!(check_print(refused)
                .unwrap_err()
                .contains("cannot be printed"));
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
