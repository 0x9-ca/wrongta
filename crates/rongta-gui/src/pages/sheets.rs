//! Test pages: the short test page with the user's own text, the test sheets
//! of [`rongta_escpos::sheets`], and a slip that tells printers apart.

use eframe::egui;
use egui::RichText;
use rongta_app::TestPage;
use rongta_escpos::render::{render, Options};
use rongta_escpos::sheets::{code_page_table, name_slip, Sheet};
use rongta_usb::{usb_serial_from_instance, UsbPrinter};

use super::preview::Preview;
use super::{
    check_print, dpi, labelled, main_button, paper_remark, send_button, split, PageAction, PageEnv,
    Worker,
};

/// What the page can print.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Choice {
    /// The test page with the user's text.
    #[default]
    Own,
    NameSlip,
    Sheet(Sheet),
    /// One code page by its number, also one that this program has no name for.
    CodePage,
}

impl Choice {
    fn all() -> impl Iterator<Item = Choice> {
        let sheets = Sheet::ALL.into_iter().map(Choice::Sheet);
        [Choice::Own, Choice::NameSlip]
            .into_iter()
            .chain(sheets)
            .chain([Choice::CodePage])
    }

    fn title(self) -> &'static str {
        match self {
            Choice::Own => "Test page",
            Choice::NameSlip => "Which printer is this?",
            Choice::Sheet(sheet) => sheet.title(),
            Choice::CodePage => "One code page",
        }
    }

    fn help(self) -> &'static str {
        match self {
            Choice::Own => "A short page with your own text, to see whether the printer prints.",
            Choice::NameSlip => {
                "Prints the name of the selected printer in large letters. The slip comes out of \
                 the printer that this name belongs to."
            }
            Choice::Sheet(sheet) => sheet.help(),
            Choice::CodePage => {
                "The characters 80 to FF of one code page, chosen by its number. Use it to find \
                 the number of a page that the printer's manual does not name."
            }
        }
    }
}

/// Everything the printed bytes depend on.
#[derive(Clone, PartialEq)]
struct Inputs {
    choice: Choice,
    page: TestPage,
    code_page: u8,
    width_dots: u16,
    name: String,
    details: Vec<(&'static str, String)>,
}

impl Inputs {
    fn build(&self) -> Result<Vec<u8>, String> {
        let data = match self.choice {
            Choice::Own => {
                self.page.check()?;
                self.page.encode()
            }
            Choice::NameSlip if self.details.is_empty() => {
                return Err("Select a printer on the left first.".into())
            }
            Choice::NameSlip => {
                let details: Vec<_> = self.details.iter().map(|(l, v)| (*l, v.as_str())).collect();
                name_slip(&self.name, &details, self.width_dots)
            }
            Choice::Sheet(sheet) => sheet.build(self.width_dots),
            Choice::CodePage => code_page_table(self.code_page, self.width_dots),
        };
        check_print(&data)?;
        Ok(data)
    }
}

/// What the name slip says about a printer, with the names that Windows and
/// this program use for it.
fn details(printer: &UsbPrinter) -> Vec<(&'static str, String)> {
    let serial = printer
        .serial
        .as_deref()
        .or_else(|| usb_serial_from_instance(&printer.instance));
    vec![
        (
            "Port",
            printer
                .usb_port
                .as_ref()
                .unwrap_or(&printer.port_name)
                .clone(),
        ),
        (
            "Model",
            printer.model.clone().unwrap_or_else(|| "unknown".into()),
        ),
        ("Serial number", serial.unwrap_or("none").into()),
        ("USB instance", printer.instance.clone()),
    ]
}

/// The page "Test pages".
#[derive(Default)]
pub(crate) struct SheetsPage {
    choice: Choice,
    /// The user's own test page.
    page: TestPage,
    code_page: u8,
    built: Option<(Inputs, Result<Vec<u8>, String>)>,
    /// Paper length of each sheet in dots, for a paper width.
    lengths: Option<(u16, [usize; Sheet::ALL.len()])>,
    measuring: Worker<(u16, [usize; Sheet::ALL.len()])>,
    preview: Preview,
}

impl SheetsPage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        self.measure(ui.ctx(), env);
        let mut actions = Vec::new();
        split(
            ui,
            "test pages",
            self,
            |ui, page| {
                ui.heading("Test pages");
                ui.label(
                    RichText::new(
                        "No print of these pages on an RP332 is recorded yet. None of them \
                         changes a setting of the printer.",
                    )
                    .weak(),
                );
                if let Some(remark) = paper_remark(env) {
                    ui.label(RichText::new(remark).color(ui.visuals().warn_fg_color));
                }
                ui.add_space(8.0);
                page.list_ui(ui, env);
                ui.add_space(8.0);
                page.choice_ui(ui);
                ui.add_space(8.0);
                actions.extend(page.print_ui(ui, env));
            },
            |ui, page| {
                if let Some((_, Ok(data))) = &page.built {
                    page.preview.show(ui, data, env.width_dots);
                }
            },
        );
        actions
    }

    /// Find out how long the sheets are, on a worker, because it draws them.
    fn measure(&mut self, ctx: &egui::Context, env: &PageEnv<'_>) {
        match self.measuring.poll() {
            Some(Ok(lengths)) => self.lengths = Some(lengths),
            // The list then shows no lengths. Nothing else needs them.
            Some(Err(_)) => self.lengths = Some((env.width_dots, [0; Sheet::ALL.len()])),
            None => {}
        }
        let width_dots = env.width_dots;
        let known = self.lengths.is_some_and(|(width, _)| width == width_dots);
        if !known && !self.measuring.is_running() {
            self.measuring.start(ctx, env.synchronous, move || {
                let options = Options {
                    width_dots,
                    ..Options::default()
                };
                let length = |sheet: Sheet| {
                    render(&sheet.build(width_dots), &options).map_or(0, |page| page.paper_dots())
                };
                Ok((width_dots, Sheet::ALL.map(length)))
            });
        }
    }

    fn list_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) {
        for choice in Choice::all() {
            let mut text = choice.title().to_string();
            if let (Choice::Sheet(sheet), Some((_, lengths))) = (choice, &self.lengths) {
                let index = Sheet::ALL.iter().position(|s| *s == sheet).unwrap_or(0);
                let mm = f64::from(lengths[index] as u32) * 25.4 / f64::from(dpi(env.printer));
                if mm > 0.0 {
                    text.push_str(&format!(" ({mm:.0} mm)"));
                }
            }
            ui.radio_value(&mut self.choice, choice, text);
        }
    }

    /// What the chosen sheet is for, and its own choices.
    fn choice_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(self.choice.help());
        match self.choice {
            Choice::Own => self.own_page_ui(ui),
            Choice::CodePage => {
                labelled(ui, "Number of the code page", |ui| {
                    ui.add(egui::DragValue::new(&mut self.code_page))
                });
            }
            Choice::NameSlip | Choice::Sheet(_) => {}
        }
    }

    fn own_page_ui(&mut self, ui: &mut egui::Ui) {
        let page = &mut self.page;
        for (label, text, rows) in [
            ("Title", &mut page.title, 1),
            ("Subtitle", &mut page.subtitle, 1),
            ("Text", &mut page.body, 3),
        ] {
            let label = ui.label(label);
            let width = ui.available_width().min(420.0);
            if rows == 1 {
                ui.add(egui::TextEdit::singleline(text).desired_width(width))
            } else {
                ui.add(
                    egui::TextEdit::multiline(text)
                        .desired_width(width)
                        .desired_rows(rows),
                )
            }
            .labelled_by(label.id);
        }
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut page.bold, "Bold title");
            ui.checkbox(&mut page.align_center, "Centered title");
            for (name, value, range) in [
                ("Title width", &mut page.width, 1..=8),
                ("Title height", &mut page.height, 1..=8),
                ("Blank lines at the end", &mut page.feed, 0..=10),
            ] {
                labelled(ui, name, |ui| {
                    ui.add(egui::DragValue::new(value).range(range))
                });
            }
            ui.checkbox(&mut page.cut, "Cut the paper");
        });
    }

    fn print_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Option<PageAction> {
        let inputs = Inputs {
            choice: self.choice,
            page: self.page.clone(),
            code_page: self.code_page,
            width_dots: env.width_dots,
            name: env.printer_name.to_string(),
            details: env.printer.map(details).unwrap_or_default(),
        };
        if self
            .built
            .as_ref()
            .is_none_or(|(built, _)| *built != inputs)
        {
            let result = inputs.build();
            self.built = Some((inputs, result));
        }
        let (_, result) = self.built.as_ref()?;
        if let Err(e) = result {
            ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
        }
        let button = main_button(ui, "Print");
        let problem = result.as_ref().err().map(String::as_str);
        if !send_button(ui, env, button, problem) {
            return None;
        }
        Some(PageAction::Send {
            label: format!("Print \"{}\"", self.choice.title()),
            data: result.as_ref().ok()?.clone(),
            private: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{assert_nothing_is_cut_off, printer, sent, Fixture, User};
    use rongta_escpos::decode::{decode, Kind};

    struct Desk {
        page: SheetsPage,
        user: User,
        fixture: Fixture,
    }

    impl Desk {
        fn new() -> Self {
            Desk {
                page: SheetsPage::default(),
                user: User::new(1100.0, 1400.0),
                fixture: Fixture {
                    printer: printer("80Series2"),
                    ..Default::default()
                },
            }
        }

        fn click(&mut self, name: &str) -> Vec<PageAction> {
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user.click(name, &mut |ui| page.show(ui, &env))
        }

        fn fill(&mut self, name: &str, text: &str) {
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user.fill(name, text, &mut |ui| page.show(ui, &env));
        }

        fn names(&mut self) -> Vec<String> {
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user.look(&mut |ui| page.show(ui, &env));
            let widgets = self.user.look(&mut |ui| page.show(ui, &env));
            widgets.into_iter().map(|widget| widget.name).collect()
        }

        /// Whether the Print button is on.
        fn can_print(&mut self, env: &PageEnv<'_>) -> bool {
            let page = &mut self.page;
            self.user
                .find("Print", &mut |ui| page.show(ui, env))
                .unwrap()
                .enabled
        }

        fn print(&mut self) -> Vec<u8> {
            let actions = self.click("Print");
            let (_, data, private) = sent(&actions);
            assert!(!private);
            data.to_vec()
        }
    }

    /// The printed text without the control characters.
    fn text(data: &[u8]) -> String {
        let text = decode(data).filter_map(|command| match command.kind {
            Kind::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
            _ => None,
        });
        text.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_test_page_sends_the_bytes_of_version_0_4_0() {
        let data = b"\x1B@\x1Ba\x01\x1BE\x01\x1D!\x00RONGTA\n\x1D!\x00\x1BE\x00Printer test\n\
            ========================\n\x1Ba\x001234567890 ABCDEFGHIJ\nESC/POS test page\n\n\n\x1DV\x01";
        let mut desk = Desk::new();
        assert_eq!(desk.print(), data);
        desk.fill("Title", "Shop");
        desk.fill("Text", "one\ntwo");
        desk.click("Bold title");
        desk.click("Cut the paper");
        let changed = TestPage {
            title: "Shop".into(),
            body: "one\ntwo".into(),
            bold: false,
            cut: false,
            ..TestPage::default()
        };
        assert_eq!(desk.print(), changed.encode());
    }

    #[test]
    fn text_that_the_test_page_cannot_print_is_refused() {
        let mut desk = Desk::new();
        desk.page.page.body = "bell \u{7}".into();
        assert!(desk
            .names()
            .iter()
            .any(|name| name.contains("control character U+0007")));
        let fixture = Fixture::default();
        assert!(!desk.can_print(&fixture.env()));
    }

    #[test]
    fn every_sheet_shows_its_help_and_length_and_prints_as_the_library_builds_it() {
        let mut desk = Desk::new();
        for sheet in Sheet::ALL {
            let names = desk.names();
            let title = format!("{} (", sheet.title());
            let entry = names
                .iter()
                .find(|n| n.starts_with(&title) && n.ends_with(" mm)"));
            desk.click(entry.unwrap_or_else(|| panic!("{title} in {names:?}")));
            assert!(desk.names().iter().any(|name| name == sheet.help()));
            assert_eq!(desk.print(), sheet.build(576));
        }
        // Narrow paper gives other sheets with other lengths.
        let before = desk.page.lengths.unwrap();
        desk.fixture.width_dots = 384;
        assert_eq!(desk.print(), Sheet::Density.build(384));
        let after = desk.page.lengths.unwrap();
        assert_eq!(after.0, 384);
        assert_ne!(after.1, before.1);
        assert!(after.1.iter().all(|dots| *dots > 100));
    }

    #[test]
    fn a_code_page_is_chosen_by_number() {
        let mut desk = Desk::new();
        desk.click("One code page");
        desk.page.code_page = 19;
        let data = desk.print();
        assert_eq!(data, code_page_table(19, 576));
        assert!(decode(&data).any(|command| command.kind == Kind::CodePage(19)));
    }

    #[test]
    fn the_name_slip_names_the_selected_printer() {
        let mut desk = Desk::new();
        desk.click("Which printer is this?");
        let slip = text(&desk.print());
        for part in [
            "Demo printer",
            "Port: USB001",
            "Model: 80Series2",
            "Serial number: S1",
        ] {
            assert!(slip.contains(part), "{part} in {slip}");
        }
        // Another printer is another slip.
        desk.fixture.printer = printer("RP58");
        assert!(text(&desk.print()).contains("Model: RP58"));
        // Without a printer there is nothing to name.
        let fixture = Fixture::default();
        let none = PageEnv {
            printer: None,
            printer_name: "",
            ready: false,
            ..fixture.env()
        };
        assert!(!desk.can_print(&none));
        assert!(desk.page.built.as_ref().unwrap().1.is_err());
    }

    #[test]
    fn everything_can_be_reached_on_a_narrow_page() {
        for choice in Choice::all() {
            let mut desk = Desk::new();
            desk.page.choice = choice;
            let env = desk.fixture.env();
            let page = &mut desk.page;
            assert_nothing_is_cut_off(&mut |ui| page.show(ui, &env));
        }
    }
}
