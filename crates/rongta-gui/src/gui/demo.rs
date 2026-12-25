//! The state of the simulated printers of `--demo`, chosen in the title row.

use eframe::egui;
use egui::RichText;

use rongta_app::sim::{Sim, SimState};

use super::jobs::BackendKind;
use super::style::ACCENT;
use super::RongtaGui;

/// What the printers report when the demo starts: a state that shows a
/// warning on the Status tab while everything still prints.
pub(super) const FIRST_STATE: SimState = SimState::NearEnd;

fn state_label(state: SimState) -> &'static str {
    match state {
        SimState::Ok => "Ready",
        SimState::NearEnd => "Paper low",
        SimState::PaperOut => "Out of paper",
        SimState::CoverOpen => "Cover open",
        SimState::Offline => "Offline",
        SimState::CutterError => "Cutter error",
        SimState::Silent => "Does not answer",
        SimState::Garbage => "Answers with other data",
    }
}

impl RongtaGui {
    /// The DEMO mark and the choice of what the simulated printers report.
    pub(super) fn demo_control(&mut self, ui: &mut egui::Ui) {
        let BackendKind::Demo(sim) = &self.backend else {
            return;
        };
        super::frame::in_row(ui, 165.0, |ui, _| {
            let label = ui.label(RichText::new("DEMO").color(ACCENT).strong());
            state_choice(ui, sim, label.id);
        });
    }
}

fn state_choice(ui: &mut egui::Ui, sim: &Sim, label: egui::Id) {
    // No printer has this name, so this is the state of all of them.
    let now = sim.state_of("");
    let mut chosen = now;
    egui::ComboBox::from_id_salt("demo_state")
        .selected_text(state_label(now))
        .show_ui(ui, |ui| {
            for state in SimState::ALL {
                ui.selectable_value(&mut chosen, state, state_label(state));
            }
        })
        .response
        .labelled_by(label)
        .on_hover_text(
            "What the simulated printers report. Press \"Query status\" to read it. Nothing is \
             sent to a real printer.",
        );
    if chosen != now {
        sim.set_state(chosen);
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::DeviceOp;
    use super::super::testing::demo_gui;
    use super::*;

    #[test]
    fn the_demo_reports_the_chosen_state() {
        let mut gui = demo_gui("demo_state");
        gui.select_printer(0);
        let BackendKind::Demo(sim) = gui.backend.clone() else {
            panic!("the demo uses the simulator");
        };
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        let report = gui.app.status.unwrap();
        assert!(report.printer.online && report.paper.near_end);

        sim.set_state(SimState::CoverOpen);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(!gui.app.status.unwrap().printer.online);

        sim.set_state(SimState::Silent);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.app.last_error.is_some());
    }

    #[test]
    fn every_state_has_a_name_of_its_own() {
        let mut names: Vec<_> = SimState::ALL.into_iter().map(state_label).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), SimState::ALL.len());
    }
}
