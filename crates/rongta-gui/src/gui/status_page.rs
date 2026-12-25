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
    // Not a grid: that does not make room for a row that wraps.
    let names = ["Printer", "Offline cause", "Error", "Paper"];
    let font = egui::TextStyle::Body.resolve(ui.style());
    let widths = names.map(|name| {
        let text = name.to_owned();
        ui.painter()
            .layout_no_wrap(text, font.clone(), WEAK_TEXT)
            .size()
            .x
    });
    let width = widths.into_iter().fold(0.0, f32::max);
    let row = |ui: &mut egui::Ui, name: &str, add: &dyn Fn(&mut egui::Ui)| {
        ui.horizontal_top(|ui| {
            let label = ui.horizontal(|ui| ui.label(name)).inner.rect.width();
            ui.add_space(width - label + 16.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                add(ui);
            });
        });
    };
    row(ui, names[0], &|ui| {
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
        let level = if report.printer.drawer_pin3_high {
            "high"
        } else {
            "low"
        };
        ui.label(RichText::new(format!("drawer pin 3: {level}")).color(WEAK_TEXT));
    });
    row(ui, names[1], &|ui| {
        let offline = &report.offline;
        flag(ui, offline.cover_open, "cover open", "cover closed");
        flag(
            ui,
            offline.paper_end,
            "stopped, out of paper",
            "not stopped by the paper",
        );
        flag(ui, offline.error, "error", "no error");
        flag(
            ui,
            offline.feeding_by_button,
            "feeding by button",
            "not feeding by button",
        );
    });
    row(ui, names[2], &|ui| {
        let error = &report.error;
        flag(ui, error.cutter_error, "cutter error", "cutter ok");
        flag(
            ui,
            error.unrecoverable,
            "error that needs service",
            "no error that needs service",
        );
        flag(
            ui,
            error.auto_recoverable,
            "error that clears itself",
            "no error that clears itself",
        );
        flag(
            ui,
            error.recoverable,
            "error that can be cleared",
            "no error that can be cleared",
        );
    });
    row(ui, names[3], &|ui| {
        let paper = &report.paper;
        flag(ui, paper.near_end, "paper near its end", "paper level ok");
        flag(ui, paper.paper_end, "out of paper", "paper loaded");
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
        let mut trouble = false;
        let at = self.app.status_at.map(rongta_app::time_text);
        match self.app.status {
            Some(report) => {
                if let Some(at) = at {
                    ui.label(RichText::new(format!("Answered at {at}")).weak());
                }
                status_grid(ui, &report);
                trouble = report.summary() != "online";
            }
            None if self.status_failed => {
                trouble = true;
                let at = at.map(|at| format!(" at {at}")).unwrap_or_default();
                error_ui(
                    ui,
                    &format!(
                        "The last status query failed{at}: the state of the printer is unknown."
                    ),
                );
            }
            None if self.app.selected_printer().is_none() => {
                ui.label(self.no_printer_text());
            }
            None => {
                ui.label(
                    "Press \"Query status\" to ask the printer whether it is ready and has paper.",
                );
            }
        }
        if trouble {
            ui.add_space(6.0);
            if ui.button("What can I do?").clicked() {
                self.open_help();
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

#[cfg(test)]
mod tests {
    use rongta_app::sim::SimState;

    use super::super::testing::{demo_gui, sim};
    use super::super::Tab;
    use super::*;

    /// The status only names a problem. The way to its solution is a button.
    #[test]
    fn a_printer_that_is_not_ready_leads_to_the_help_page() {
        for (state, offered) in [
            (SimState::Ok, false),
            (SimState::NearEnd, true),
            (SimState::CoverOpen, true),
            (SimState::Silent, true),
        ] {
            let mut gui = demo_gui("status_help");
            sim(&gui).set_state(state);
            gui.start_device_op("Query status", DeviceOp::QueryStatus);
            gui.poll_jobs();
            gui.open_own_page(Tab::Status);
            let user = crate::pages::testing::User::new(900.0, 900.0);
            let mut page = |ui: &mut egui::Ui| {
                gui.draw(ui);
                Vec::new()
            };
            let button = user.find("What can I do?", &mut page);
            assert_eq!(button.is_some(), offered, "{state:?}");
            if offered {
                user.click("What can I do?", &mut page);
                assert!(user.find("Check again", &mut page).is_some());
            }
        }
    }
}
