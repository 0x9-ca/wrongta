//! Move the paper, cut it, open the cash drawer or beep.
//!
//! Every button sends its one command alone, without a reset before or after
//! it, so that the modes of the printer stay as they are.

use eframe::egui;
use rongta_escpos::{CutMode, EscPos};

use super::{choice, column, hint, labelled, send, send_button, PageAction, PageEnv};

/// The page "Paper and drawer".
pub(crate) struct HardwarePage {
    feed: u8,
    cut: CutMode,
    drawer_pin: u8,
    beeps: u8,
    beep_length: u8,
}

impl Default for HardwarePage {
    fn default() -> Self {
        HardwarePage {
            feed: 3,
            cut: CutMode::Partial,
            drawer_pin: 2,
            beeps: 1,
            beep_length: 2,
        }
    }
}

impl HardwarePage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        column(ui, "hardware", |ui| {
            ui.heading("Paper and drawer");
            let mut actions = Vec::new();
            let mut press = |ui: &mut egui::Ui, label: &str, problem: Option<&str>, esc: EscPos| {
                if send_button(ui, env, egui::Button::new(label), problem) {
                    actions.push(send(label, esc.into_bytes()));
                }
            };
            self.paper_ui(ui, &mut press);
            ui.add_space(12.0);
            self.drawer_ui(ui, &mut press);
            ui.add_space(12.0);
            self.beep_ui(ui, &mut press);
            ui.add_space(8.0);
            hint(
                ui,
                "The cash drawer and the beep have not been tested on the RP332.",
            );
            actions
        })
    }

    /// Feed and cut are the bytes of `App::feed_and_cut`.
    fn paper_ui(
        &mut self,
        ui: &mut egui::Ui,
        press: &mut impl FnMut(&mut egui::Ui, &str, Option<&str>, EscPos),
    ) {
        ui.strong("Paper");
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Lines to feed", |ui| {
                ui.add(egui::DragValue::new(&mut self.feed).range(0..=50))
            });
            choice(
                ui,
                "Kind of cut",
                &mut self.cut,
                &[
                    (CutMode::Partial, "Partial cut"),
                    (CutMode::Full, "Full cut"),
                ],
            );
        });
        ui.horizontal_wrapped(|ui| {
            let mut feed = EscPos::new();
            feed.feed(self.feed);
            let nothing = (self.feed == 0).then_some("Choose at least one line.");
            press(ui, "Feed paper", nothing, feed.clone());
            let mut cut = EscPos::new();
            cut.cut(self.cut);
            press(ui, "Cut", None, cut);
            feed.cut(self.cut);
            press(ui, "Feed and cut", nothing, feed);
        });
        hint(
            ui,
            "The cutter sits about 1 cm behind the print head. Feed about 3 lines before a cut, or \
             it goes through the last lines.",
        );
    }

    /// The pulse is the one of the Windows driver.
    fn drawer_ui(
        &mut self,
        ui: &mut egui::Ui,
        press: &mut impl FnMut(&mut egui::Ui, &str, Option<&str>, EscPos),
    ) {
        ui.strong("Cash drawer");
        ui.horizontal_wrapped(|ui| {
            choice(
                ui,
                "Drawer connector",
                &mut self.drawer_pin,
                &[(2, "Pin 2 (usual)"), (5, "Pin 5 (second drawer)")],
            );
            let mut drawer = EscPos::new();
            drawer.kick_drawer(self.drawer_pin, 0x19, 0xFF);
            press(ui, "Open cash drawer", None, drawer);
        });
        hint(ui, "Not every printer has a connector for a second drawer.");
    }

    fn beep_ui(
        &mut self,
        ui: &mut egui::Ui,
        press: &mut impl FnMut(&mut egui::Ui, &str, Option<&str>, EscPos),
    ) {
        ui.strong("Beep");
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Beeps", |ui| {
                ui.add(egui::DragValue::new(&mut self.beeps).range(1..=9))
            });
            labelled(ui, "Length of a beep", |ui| {
                ui.add(egui::DragValue::new(&mut self.beep_length).range(1..=9))
            });
            let mut beep = EscPos::new();
            // The ranges above are the ones the command has.
            let _ = beep.beep(self.beeps, self.beep_length);
            press(ui, "Beep now", None, beep);
        });
        hint(
            ui,
            "1 is the shortest beep, 9 the longest. Not every printer has a beeper.",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{assert_nothing_is_cut_off, sent, Fixture, User};

    #[test]
    fn each_button_sends_its_command_alone() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 800.0);
        let mut page = HardwarePage {
            feed: 2,
            ..HardwarePage::default()
        };
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        for (button, bytes) in [
            ("Feed paper", &b"\n\n"[..]),
            ("Cut", b"\x1DV\x01"),
            ("Feed and cut", b"\n\n\x1DV\x01"),
            // What rongta_app::App::open_drawer and the driver send.
            ("Open cash drawer", b"\x1Bp\x00\x19\xFF"),
            ("Beep now", b"\x1BB\x01\x02"),
        ] {
            let actions = user.click(button, &mut draw);
            assert_eq!(sent(&actions), (button, bytes, false));
        }
        user.choose("Kind of cut", "Full cut", &mut draw);
        user.choose("Drawer connector", "Pin 5 (second drawer)", &mut draw);
        assert_eq!(sent(&user.click("Cut", &mut draw)).1, b"\x1DV\x00");
        assert_eq!(
            sent(&user.click("Open cash drawer", &mut draw)).1,
            b"\x1Bp\x01\x19\xFF"
        );
    }

    #[test]
    fn nothing_is_sent_without_a_free_printer() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 800.0);
        let mut page = HardwarePage::default();
        for has_printer in [true, false] {
            let mut draw = |ui: &mut egui::Ui| {
                let mut env = fixture.env();
                env.ready = false;
                env.printer = env.printer.filter(|_| has_printer);
                page.show(ui, &env)
            };
            for button in ["Feed paper", "Cut", "Open cash drawer", "Beep now"] {
                assert!(!user.find(button, &mut draw).unwrap().enabled, "{button}");
            }
        }
    }

    #[test]
    fn everything_fits_a_narrow_area() {
        let fixture = Fixture::default();
        let mut page = HardwarePage::default();
        assert_nothing_is_cut_off(&mut |ui| page.show(ui, &fixture.env()));
    }
}
