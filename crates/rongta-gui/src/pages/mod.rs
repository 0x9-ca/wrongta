//! Pages that live outside `gui.rs`.
//!
//! A page owns its state and draws itself. It cannot reach the window: it
//! reads a [`PageEnv`] and returns [`PageAction`]s, which the window carries
//! out. That keeps every device access, its lock and its log in one place and
//! lets each page be tested without a window or a printer.

// Until the window shows a page, its public items have no caller.
#![allow(dead_code)]

pub(crate) mod copy_setup;
pub(crate) mod documents;
pub(crate) mod preview;
pub(crate) mod report;
pub(crate) mod troubleshoot;

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use eframe::egui;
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

#[cfg(test)]
pub(crate) mod testing {
    //! Helpers for the tests of the pages.

    use super::*;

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
    fn newer_work_replaces_older_work() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        worker.start(&ctx, true, || Ok(1));
        worker.start(&ctx, true, || Ok(2));
        assert_eq!(worker.poll(), Some(Ok(2)));
        assert!(worker.poll().is_none());
    }
}
