//! Pages that live outside `gui.rs`.
//!
//! A page owns its state and draws itself. It cannot reach the window: it
//! reads a [`PageEnv`] and returns [`PageAction`]s, which the window carries
//! out. That keeps every device access, its lock and its log in one place and
//! lets each page be tested without a window or a printer.

// Until the window shows a page, its public items have no caller.
#![allow(dead_code)]

pub(crate) mod preview;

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
    fn newer_work_replaces_older_work() {
        let ctx = egui::Context::default();
        let mut worker = Worker::default();
        worker.start(&ctx, true, || Ok(1));
        worker.start(&ctx, true, || Ok(2));
        assert_eq!(worker.poll(), Some(Ok(2)));
        assert!(worker.poll().is_none());
    }
}
