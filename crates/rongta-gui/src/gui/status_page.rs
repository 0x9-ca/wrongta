//! The Status tab.

use eframe::egui;
use egui::RichText;

use rongta_escpos::StatusReport;

use super::jobs::DeviceOp;
use super::style::{error_ui, ERROR, SUCCESS, WEAK_TEXT};
use super::RongtaGui;

fn status_grid(ui: &mut egui::Ui, report: &StatusReport) {
    let flag = |ui: &mut egui::Ui, on: bool, text: &str| {
        if on {
            ui.colored_label(ERROR, text);
        } else {
            ui.colored_label(SUCCESS, format!("{text}: ok"));
        }
    };
    ui.label(RichText::new(report.summary()).strong());
    ui.add_space(6.0);
    egui::Grid::new("status")
        .num_columns(2)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            ui.label("Printer");
            ui.horizontal(|ui| {
                if report.printer.online {
                    ui.colored_label(SUCCESS, "online");
                } else {
                    ui.colored_label(ERROR, "offline");
                }
                flag(ui, report.printer.waiting_recovery, "waiting recovery");
                flag(ui, report.printer.feed_button, "feed button");
                ui.label(
                    RichText::new(format!(
                        "drawer pin 3: {}",
                        if report.printer.drawer_pin3_high {
                            "high"
                        } else {
                            "low"
                        }
                    ))
                    .color(WEAK_TEXT),
                );
            });
            ui.end_row();
            ui.label("Offline cause");
            ui.horizontal(|ui| {
                flag(ui, report.offline.cover_open, "cover open");
                flag(ui, report.offline.paper_end, "paper end");
                flag(ui, report.offline.error, "error");
                flag(ui, report.offline.feeding_by_button, "feed button");
            });
            ui.end_row();
            ui.label("Error");
            ui.horizontal(|ui| {
                flag(ui, report.error.cutter_error, "cutter error");
                flag(ui, report.error.unrecoverable, "unrecoverable");
                flag(ui, report.error.auto_recoverable, "auto recoverable");
                flag(ui, report.error.recoverable, "recoverable");
            });
            ui.end_row();
            ui.label("Paper");
            ui.horizontal(|ui| {
                flag(ui, report.paper.near_end, "near end");
                flag(ui, report.paper.paper_end, "paper end");
            });
            ui.end_row();
        });
}

impl RongtaGui {
    pub(super) fn status_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Status");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.device_ready(), egui::Button::new("Query status"))
                .clicked()
            {
                self.start_device_op("Query status", DeviceOp::QueryStatus);
            }
            if self.selected_busy() {
                ui.spinner();
            }
        });
        ui.separator();
        match self.app.status {
            Some(report) => status_grid(ui, &report),
            None if self.app.status_raw.is_some() => {
                error_ui(
                    ui,
                    "The last status query failed: the printer state is unknown.",
                );
            }
            None => {
                ui.label("No status queried yet.");
            }
        }
        if let Some(raw) = self.app.status_raw {
            ui.add_space(6.0);
            ui.label(RichText::new("Raw answers (DLE EOT 1..4)").strong());
            let text = raw
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    format!(
                        "{}: {}",
                        i + 1,
                        b.map(|v| format!("{v:02X}")).unwrap_or_else(|| "--".into())
                    )
                })
                .collect::<Vec<_>>()
                .join("   ");
            ui.label(RichText::new(text).monospace());
        }
    }
}
