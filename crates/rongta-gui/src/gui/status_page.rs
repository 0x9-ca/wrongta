//! The Status tab.

use eframe::egui;
use egui::RichText;

use rongta_escpos::StatusReport;

use super::jobs::DeviceOp;
use super::style::{error_ui, ERROR, SUCCESS, WEAK_TEXT};
use super::RongtaGui;

fn status_grid(ui: &mut egui::Ui, report: &StatusReport) {
    // Words for both states: "paper end: ok" does not say which one it is.
    let flag = |ui: &mut egui::Ui, on: bool, fault: &str, fine: &str| {
        if on {
            ui.colored_label(ERROR, fault);
        } else {
            ui.colored_label(SUCCESS, fine);
        }
    };
    ui.label(RichText::new(report.summary()).strong());
    ui.add_space(6.0);
    egui::Grid::new("status")
        .num_columns(2)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            ui.label("Printer");
            ui.horizontal_wrapped(|ui| {
                if report.printer.online {
                    ui.colored_label(SUCCESS, "online");
                } else {
                    ui.colored_label(ERROR, "offline");
                }
                flag(
                    ui,
                    report.printer.waiting_recovery,
                    "waiting for recovery",
                    "not waiting for recovery",
                );
                flag(
                    ui,
                    report.printer.feed_button,
                    "feed button pressed",
                    "feed button released",
                );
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
            ui.horizontal_wrapped(|ui| {
                flag(ui, report.offline.cover_open, "cover open", "cover closed");
                flag(
                    ui,
                    report.offline.paper_end,
                    "stopped, out of paper",
                    "not stopped by the paper",
                );
                flag(ui, report.offline.error, "error", "no error");
                flag(
                    ui,
                    report.offline.feeding_by_button,
                    "feeding by button",
                    "not feeding by button",
                );
            });
            ui.end_row();
            ui.label("Error");
            ui.horizontal_wrapped(|ui| {
                flag(ui, report.error.cutter_error, "cutter error", "cutter ok");
                flag(
                    ui,
                    report.error.unrecoverable,
                    "error that needs service",
                    "no error that needs service",
                );
                flag(
                    ui,
                    report.error.auto_recoverable,
                    "error that clears itself",
                    "no error that clears itself",
                );
                flag(
                    ui,
                    report.error.recoverable,
                    "error that can be cleared",
                    "no error that can be cleared",
                );
            });
            ui.end_row();
            ui.label("Paper");
            ui.horizontal_wrapped(|ui| {
                flag(
                    ui,
                    report.paper.near_end,
                    "paper near its end",
                    "paper level ok",
                );
                flag(ui, report.paper.paper_end, "out of paper", "paper loaded");
            });
            ui.end_row();
        });
}

impl RongtaGui {
    pub(super) fn status_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Printer status");
        ui.horizontal_wrapped(|ui| {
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
        let at = self.app.status_at.map(rongta_app::time_text);
        match self.app.status {
            Some(report) => {
                if let Some(at) = at {
                    ui.label(RichText::new(format!("Answered at {at}")).weak());
                }
                status_grid(ui, &report)
            }
            None if self.status_failed => {
                let at = at.map(|at| format!(" at {at}")).unwrap_or_default();
                error_ui(
                    ui,
                    &format!(
                        "The last status query failed{at}: the state of the printer is unknown."
                    ),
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
