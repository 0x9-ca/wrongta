//! Messages and questions: the toast, the error banner's text and the modal
//! dialogs.

use std::time::{Duration, Instant};

use eframe::egui;

use rongta_app::LogEntry;

use super::style::{ERROR, SUCCESS};
use super::RongtaGui;

pub(super) struct Toast {
    pub(super) message: String,
    pub(super) ok: bool,
    at: Instant,
}

/// A question the user must answer before the GUI continues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Confirm {
    /// Switch to the printer with this port name (shown by the name, its
    /// Windows queues) although the settings have unsaved changes.
    SwitchPrinter(String, String),
    /// Delete every Rongta print queue.
    RemoveQueues,
}

impl RongtaGui {
    pub(super) fn toast(&mut self, message: impl Into<String>, ok: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            ok,
            at: Instant::now(),
        });
    }

    /// Show an error in the error banner (it stays until dismissed) and keep
    /// it in the Activity log. No toast repeats it.
    pub(super) fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::error(message.clone()));
        self.app.last_error = Some(message);
    }

    pub(super) fn report_success(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::success(message.clone()));
        self.toast(message, true);
    }

    pub(super) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        // 0 = cancel, 1 = primary, 2 = secondary.
        let mut choice: Option<u8> = None;
        // Unsaved Windows queue settings: saved only by their own Save
        // button (a job that may ask for administrator rights), so this
        // dialog offers no "Save, then switch" for them.
        let queue_edits = !self.queue_panel.edits.is_empty();
        let settings_edits = self.app.has_unsaved_changes();
        let edited_queue = match &self.queue_panel.view {
            Some(Ok(view)) => view.queue.clone(),
            _ => "the queue".to_string(),
        };
        let response = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            match &confirm {
                Confirm::SwitchPrinter(_, name) => {
                    ui.heading("Unsaved changes");
                    if settings_edits || !queue_edits {
                        ui.label(format!(
                            "The settings have unsaved changes. Switching to {name} loads its \
                             settings and discards the changes unless you save them first."
                        ));
                    }
                    if queue_edits {
                        ui.label(format!(
                            "The Windows queue settings of {edited_queue} have unsaved changes. \
                             Switching to {name} shows its own queue and discards them. To keep \
                             them, press Cancel and save them with the Save button at the bottom \
                             of the Windows queue settings tab."
                        ));
                    }
                }
                Confirm::RemoveQueues => {
                    ui.heading("Remove Rongta printers");
                    ui.label(
                        "Delete every Windows print queue that uses a Rongta driver? Print \
                         jobs waiting in those queues are lost.",
                    );
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| match &confirm {
                Confirm::SwitchPrinter(..) => {
                    if !queue_edits
                        && ui
                            .add_enabled(
                                self.text_edits.is_empty(),
                                egui::Button::new("Save, then switch"),
                            )
                            .clicked()
                    {
                        choice = Some(1);
                    }
                    if ui.button("Discard changes").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
                Confirm::RemoveQueues => {
                    if ui.button("Remove").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
            });
        });
        if choice.is_none() && response.should_close() {
            choice = Some(0);
        }
        let Some(choice) = choice else { return };
        self.confirm = None;
        match (confirm, choice) {
            (Confirm::SwitchPrinter(port, name), 1 | 2) => {
                // "Save, then switch" never drops unsaved queue edits.
                if choice == 1 && (queue_edits || !self.save_settings()) {
                    return;
                }
                match self.app.printers.iter().position(|p| p.port_name == port) {
                    Some(index) => self.select_printer(index),
                    None => self.toast(format!("{name} is no longer connected"), false),
                }
            }
            (Confirm::RemoveQueues, 1) => self.remove_queues(),
            _ => {}
        }
    }

    pub(super) fn toast_area(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        if toast.at.elapsed() > Duration::from_secs(6) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let color = if toast.ok { SUCCESS } else { ERROR };
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(520.0);
                    ui.colored_label(color, &toast.message);
                });
            });
    }
}
