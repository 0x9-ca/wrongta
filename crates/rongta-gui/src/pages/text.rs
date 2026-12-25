//! Print a text, and move the paper, cut it, open the drawer or beep.
//!
//! A print starts with `ESC @` and ends with it, so a style, a code page or
//! the print width of narrow paper never reaches the next document. The
//! buttons for paper, drawer and beep send their one command without it and
//! leave the modes of the printer alone.

use eframe::egui;
use egui::RichText;
use rongta_escpos::{Align, CutMode, EscPos, EscPosError, GS};

use super::preview::Preview;
use super::{choice, labelled, main_button, send_button, side_by_side, split, PageAction, PageEnv};

/// Printable dots of 80 mm paper, which `ESC @` selects.
const DEFAULT_WIDTH_DOTS: u16 = 576;

/// Width of a character of font A and B in dots.
const CELL_WIDTHS: [u16; 2] = [12, 9];

pub(crate) struct TextPage {
    text: String,
    align: Align,
    bold: bool,
    inverse: bool,
    /// Thickness in dots, 0 to 2.
    underline: u8,
    width: u8,
    height: u8,
    /// 0 is font A, 1 font B.
    font: u8,
    ending: Ending,
    /// Lines of the "Feed paper" button.
    feed: u8,
    cut: CutMode,
    drawer_pin: u8,
    beeps: u8,
    beep_length: u8,
    preview: Preview,
}

impl Default for TextPage {
    fn default() -> Self {
        TextPage {
            text: "Hello from Wrongta".into(),
            align: Align::Left,
            bold: false,
            inverse: false,
            underline: 0,
            width: 1,
            height: 1,
            font: 0,
            ending: Ending::default(),
            feed: 3,
            cut: CutMode::Partial,
            drawer_pin: 2,
            beeps: 1,
            beep_length: 2,
            preview: Preview::default(),
        }
    }
}

impl TextPage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        // In one column the preview belongs right under the text.
        let wide = side_by_side(ui);
        let mut state = (self, Vec::new());
        split(
            ui,
            "text",
            &mut state,
            |ui, (page, actions)| {
                page.text_ui(ui, env, actions);
                if wide {
                    page.hardware_ui(ui, env, actions);
                }
            },
            |ui, (page, actions)| {
                match page.bytes(env.width_dots) {
                    Ok(data) => page.preview.show(ui, &data, env.width_dots),
                    Err(_) => {
                        ui.label("The preview appears as soon as the text can be printed.");
                    }
                }
                if !wide {
                    page.hardware_ui(ui, env, actions);
                }
            },
        );
        state.1
    }

    fn text_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        ui.heading("Print text");
        let label = ui.label("Text").id;
        ui.add(
            egui::TextEdit::multiline(&mut self.text)
                .desired_rows(5)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(label);
        ui.horizontal_wrapped(|ui| {
            align_choice(ui, &mut self.align);
            choice(
                ui,
                "Underline",
                &mut self.underline,
                &[(0, "None"), (1, "Thin"), (2, "Thick")],
            );
            ui.checkbox(&mut self.bold, "Bold");
            ui.checkbox(&mut self.inverse, "White on black");
        });
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Width", |ui| {
                ui.add(egui::Slider::new(&mut self.width, 1..=8))
            });
            labelled(ui, "Height", |ui| {
                ui.add(egui::Slider::new(&mut self.height, 1..=8))
            });
            choice(
                ui,
                "Font",
                &mut self.font,
                &[(0, "A, normal"), (1, "B, small")],
            );
        });
        ui.label(
            RichText::new(format!(
                "{} characters fit on a line. Longer lines continue on the next one.",
                self.columns(env.width_dots)
            ))
            .weak(),
        );
        self.ending.ui(ui);
        let bytes = self.bytes(env.width_dots);
        let problem = bytes.as_ref().err().map(String::as_str);
        if let Some(problem) = problem {
            problem_ui(ui, problem);
        }
        let button = main_button(ui, "Print text");
        if send_button(ui, env, button, problem) {
            if let Ok(data) = bytes {
                actions.push(send("Print text", data));
            }
        }
        ui.label(
            RichText::new(
                "Text styles and accented letters have not been tested on the RP332. Check the \
                 first printout.",
            )
            .weak(),
        );
    }

    /// Buttons that send one command each. Feed and cut are the bytes of
    /// `App::feed_and_cut`, the drawer pulse is the one of the Windows driver.
    fn hardware_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        ui.add_space(8.0);
        ui.separator();
        ui.heading("Paper, cash drawer and beep");
        let mut press = |ui: &mut egui::Ui, label: &str, problem: Option<&str>, esc: EscPos| {
            if send_button(ui, env, egui::Button::new(label), problem) {
                actions.push(send(label, esc.into_bytes()));
            }
        };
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
        ui.label(
            RichText::new(
                "The cutter sits about 1 cm behind the print head. Feed about 3 lines before a \
                 cut, or it goes through the last lines.",
            )
            .weak(),
        );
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
            press(ui, "Beep", None, beep);
        });
        ui.label(
            RichText::new(
                "Not every printer has a beeper or a second drawer connector. The drawer and \
                 the beep have not been tested on the RP332.",
            )
            .weak(),
        );
    }

    /// Characters on one line of the paper.
    fn columns(&self, width_dots: u16) -> u16 {
        width_dots / (CELL_WIDTHS[usize::from(self.font.min(1))] * u16::from(self.width.max(1)))
    }

    /// The whole print, or why there is none.
    fn bytes(&self, width_dots: u16) -> Result<Vec<u8>, String> {
        if self.text.trim().is_empty() {
            return Err("Type the text to print.".into());
        }
        let mut esc = begin(width_dots);
        esc.align(self.align)
            .bold(self.bold)
            .inverse(self.inverse)
            .underline(self.underline)
            .size(self.width, self.height);
        if self.font != 0 {
            esc.font(self.font);
        }
        push_text(&mut esc, &self.text)?;
        Ok(self.ending.finish(esc))
    }
}

/// `ESC @` and, for paper that is not 80 mm wide, its print width, as
/// `rongta_image::Raster::to_escpos` sends them. Without the width a centred
/// text would run over the edge of narrow paper.
pub(super) fn begin(width_dots: u16) -> EscPos {
    let mut esc = EscPos::new();
    esc.init();
    if width_dots != DEFAULT_WIDTH_DOTS {
        let [low, high] = width_dots.to_le_bytes();
        esc.raw(&[GS, b'W', low, high]);
    }
    esc
}

/// Append lines of text in the code pages they need, the last one with a line
/// feed as well. The error names the characters that cannot be printed.
pub(super) fn push_text(esc: &mut EscPos, text: &str) -> Result<(), String> {
    esc.text_encoded(text).map_err(|e| match e {
        EscPosError::Unprintable(e) => format!("This text cannot be printed: {e}."),
        e => format!("This text cannot be printed: {e}."),
    })?;
    if !text.ends_with('\n') {
        esc.feed(1);
    }
    Ok(())
}

pub(super) fn send(label: &str, data: Vec<u8>) -> PageAction {
    PageAction::Send {
        label: label.into(),
        data,
        private: false,
    }
}

pub(super) fn align_choice(ui: &mut egui::Ui, align: &mut Align) {
    choice(
        ui,
        "Alignment",
        align,
        &[
            (Align::Left, "Left"),
            (Align::Center, "Centre"),
            (Align::Right, "Right"),
        ],
    );
}

/// Why nothing can be printed yet, next to the button that is off.
pub(super) fn problem_ui(ui: &mut egui::Ui, problem: &str) {
    ui.colored_label(ui.visuals().warn_fg_color, problem);
}

/// What happens after a print: lines of white paper and a cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Ending {
    pub(super) feed: u8,
    pub(super) cut: Option<CutMode>,
}

impl Default for Ending {
    /// As the test sheets and receipts end.
    fn default() -> Self {
        Ending {
            feed: 3,
            cut: Some(CutMode::Partial),
        }
    }
}

impl Ending {
    pub(super) fn ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Empty lines at the end", |ui| {
                ui.add(egui::DragValue::new(&mut self.feed).range(0..=50))
            });
            choice(
                ui,
                "Then",
                &mut self.cut,
                &[
                    (Some(CutMode::Partial), "Partial cut"),
                    (Some(CutMode::Full), "Full cut"),
                    (None, "No cut"),
                ],
            );
        });
    }

    /// Feed, cut and set everything back. The closing `ESC @` ends every mode
    /// this print has switched on, the code page and the print width
    /// included; the one at its start has already ended those of others.
    pub(super) fn finish(&self, mut esc: EscPos) -> Vec<u8> {
        esc.feed(self.feed);
        if let Some(mode) = self.cut {
            esc.feed_and_cut(mode, 0);
        }
        esc.init();
        esc.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{assert_nothing_is_cut_off, sent, Fixture, User};
    use rongta_escpos::codepage::CodePage;
    use rongta_escpos::decode::{decode, Kind};
    use rongta_escpos::guard::{inspect, Policy};

    fn kinds(data: &[u8]) -> Vec<Kind<'_>> {
        decode(data).map(|c| c.kind).collect()
    }

    /// ASCII text goes out as in version 0.4.0. New are the end and the cut.
    #[test]
    fn plain_text_keeps_its_bytes() {
        let page = TextPage {
            text: "Total 5.00".into(),
            ..TextPage::default()
        };
        assert_eq!(
            page.bytes(576).unwrap(),
            b"\x1B@\x1Ba\x00\x1BE\x00\x1DB\x00\x1B-\x00\x1D!\x00Total 5.00\n\n\n\n\x1DVB\x00\x1B@"
        );
    }

    #[test]
    fn a_styled_text_is_printed_and_nothing_stays_switched_on() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1400.0);
        let mut page = TextPage::default();
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.fill("Text", "Caf\u{e9} 5 \u{20ac}\nMerci", &mut draw);
        user.click("Bold", &mut draw);
        user.click("White on black", &mut draw);
        user.choose("Underline", "Thick", &mut draw);
        user.choose("Alignment", "Centre", &mut draw);
        user.choose("Font", "B, small", &mut draw);
        user.choose("Then", "Full cut", &mut draw);
        let actions = user.click("Print text", &mut draw);
        let (label, data, private) = sent(&actions);
        assert_eq!((label, private), ("Print text", false));
        let kinds = kinds(data);
        assert_eq!(kinds.first(), Some(&Kind::Init));
        assert_eq!(kinds.last(), Some(&Kind::Init));
        for kind in [
            Kind::Bold(true),
            Kind::Inverse(true),
            Kind::Underline(2),
            Kind::Align(1),
            Kind::Font(1),
            Kind::ChineseMode(false),
            Kind::CodePage(CodePage::Pc858.number()),
            Kind::Cut {
                full: true,
                feed: Some(0),
            },
        ] {
            assert!(kinds.contains(&kind), "{kind:?} in {kinds:?}");
        }
        let text: Vec<String> = kinds
            .iter()
            .filter_map(|k| match k {
                Kind::Text(t) => Some(CodePage::Pc858.decode(t)),
                _ => None,
            })
            .collect();
        assert_eq!(text.concat(), "Caf\u{e9} 5 \u{20ac}Merci");
        assert_eq!(inspect(data).policy(), Policy::Send);
    }

    #[test]
    fn characters_that_cannot_be_printed_are_named_and_not_sent() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1400.0);
        let mut page = TextPage::default();
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.fill("Text", "Tea \u{8336} 3.00", &mut draw);
        let shown = user.look(&mut draw);
        assert!(
            shown.iter().any(|w| w.name.contains("\u{8336} (U+8336)")),
            "{shown:?}"
        );
        assert!(!user.find("Print text", &mut draw).unwrap().enabled);
        user.fill("Text", "", &mut draw);
        assert!(user.find("Type the text to print.", &mut draw).is_some());
        assert!(!user.find("Print text", &mut draw).unwrap().enabled);
    }

    #[test]
    fn each_button_sends_its_command_alone() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1400.0);
        let mut page = TextPage {
            feed: 2,
            ..TextPage::default()
        };
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        for (button, bytes) in [
            ("Feed paper", &b"\n\n"[..]),
            ("Cut", b"\x1DV\x01"),
            ("Feed and cut", b"\n\n\x1DV\x01"),
            // What rongta_app::App::open_drawer and the driver send.
            ("Open cash drawer", b"\x1Bp\x00\x19\xFF"),
            ("Beep", b"\x1BB\x01\x02"),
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
    fn narrow_paper_gets_its_print_width() {
        let page = TextPage {
            align: Align::Center,
            ..TextPage::default()
        };
        assert_eq!(page.columns(576), 48);
        assert_eq!(page.columns(384), 32);
        assert!(page.bytes(384).unwrap().starts_with(b"\x1B@\x1DW\x80\x01"));
        let small = TextPage {
            font: 1,
            width: 2,
            ..TextPage::default()
        };
        assert_eq!(small.columns(576), 32);
    }

    #[test]
    fn nothing_is_sent_without_a_free_printer() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1400.0);
        let mut page = TextPage::default();
        for has_printer in [true, false] {
            let mut draw = |ui: &mut egui::Ui| {
                let mut env = fixture.env();
                env.ready = false;
                env.printer = env.printer.filter(|_| has_printer);
                page.show(ui, &env)
            };
            for button in [
                "Print text",
                "Feed paper",
                "Cut",
                "Open cash drawer",
                "Beep",
            ] {
                assert!(!user.find(button, &mut draw).unwrap().enabled, "{button}");
            }
        }
    }

    #[test]
    fn everything_fits_a_narrow_area() {
        let fixture = Fixture::default();
        let mut page = TextPage {
            text: format!("{}\n\u{8336}", "A long line without an end ".repeat(9)),
            ..TextPage::default()
        };
        assert_nothing_is_cut_off(&mut |ui| page.show(ui, &fixture.env()));
        page.text.pop();
        assert_nothing_is_cut_off(&mut |ui| page.show(ui, &fixture.env()));
    }
}
