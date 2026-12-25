//! The Activity tab.

use eframe::egui;
use egui::RichText;

use rongta_app::LogKind;

use super::style::{ACCENT, ERROR, SUCCESS, WEAK_TEXT};
use super::RongtaGui;

impl RongtaGui {
    pub(super) fn log_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Activity");
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.app.log.clear();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                // Each entry has a short coloured tag followed by the message
                // in the normal text colour.
                for entry in &self.app.log {
                    let (tag, color) = match entry.kind {
                        LogKind::Error => ("error", ERROR),
                        LogKind::Success => ("ok", SUCCESS),
                        LogKind::Sent => ("sent", ACCENT),
                        LogKind::Received => ("received", ACCENT),
                        LogKind::Info => ("info", WEAK_TEXT),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tag).monospace().color(color));
                        ui.label(entry.message.as_str());
                    });
                }
            });
    }
}
