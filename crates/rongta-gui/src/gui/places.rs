//! Every place that the window can show, in one list. The self-check and the
//! tests of the layout go through it, so that a new page or tab cannot be
//! forgotten there.

use std::path::PathBuf;

use eframe::egui;
use rongta_app::backup::SettingChange;
use rongta_settings::Section;

use super::dialogs::Confirm;
use super::page_host::own_page;
use super::profile::Import;
use super::settings_page::{settings_tabs, tab_label, Part, QUEUE_TAB};
use super::{RongtaGui, Tab};

/// A page, or one of the tabs inside the printer settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Place {
    /// The page that the window itself has on a tab. The printer settings are
    /// the two below.
    Own(Tab),
    Settings(Section, Part),
    QueueSettings,
    /// A page of [`super::page_host::pages`], by its index.
    Listed(usize),
}

impl RongtaGui {
    /// Every place, in the order in which the window offers them, with its
    /// names: the tab, the page and the tab inside it.
    pub(super) fn places(&self) -> Vec<(String, Place)> {
        let mut places = Vec::new();
        for tab in Tab::ALL {
            if let Some(page) = own_page(tab) {
                let name = |part: &str| format!("{}, {page}, {part}", tab.label());
                if tab == Tab::Settings {
                    for (section, part) in settings_tabs() {
                        let place = Place::Settings(section, part);
                        places.push((name(tab_label(section, part)), place));
                    }
                    places.push((name(QUEUE_TAB), Place::QueueSettings));
                } else if page == tab.label() {
                    places.push((page.to_string(), Place::Own(tab)));
                } else {
                    places.push((format!("{}, {page}", tab.label()), Place::Own(tab)));
                }
            }
            for (index, entry) in self.pages.iter().enumerate() {
                if entry.tab == tab {
                    let name = format!("{}, {}", tab.label(), entry.name);
                    places.push((name, Place::Listed(index)));
                }
            }
        }
        places
    }

    pub(super) fn open(&mut self, place: Place) {
        match place {
            Place::Own(tab) => self.open_own_page(tab),
            Place::Settings(section, part) => {
                self.open_own_page(Tab::Settings);
                self.settings_queue_tab = false;
                self.settings_section = section;
                self.settings_part = part;
            }
            Place::QueueSettings => {
                self.open_own_page(Tab::Settings);
                self.settings_queue_tab = true;
            }
            Place::Listed(index) => {
                let entry = &self.pages[index];
                let (tab, name) = (entry.tab, entry.name);
                self.tab = tab;
                self.chosen_pages.insert(tab, name);
            }
        }
    }
}

/// The window as it opens, and a small one, which has lists in place of the
/// tabs.
const SIZES: [egui::Vec2; 2] = [egui::vec2(1180.0, 760.0), egui::vec2(300.0, 187.0)];

/// Every question over the window, with content of a usual length.
pub(super) fn questions() -> Vec<Confirm> {
    let path = PathBuf::from("C:/Users/somebody/Documents/rongta-settings.ini");
    let change = SettingChange {
        id: "paper_width",
        label: "Paper width",
        before: "80 mm (576 dots)".into(),
        after: "58 mm (384 dots)".into(),
    };
    vec![
        Confirm::SwitchPrinter("port".into(), "Kitchen".into()),
        Confirm::LoadSettings,
        Confirm::ReplaceExport(path.clone()),
        Confirm::Import(Box::new(Import {
            path,
            settings: Default::default(),
            changes: vec![change; 30],
            problems: vec!["line 7: no such setting".into()],
            notes: Vec::new(),
        })),
        Confirm::RemoveQueues,
        Confirm::Close,
        Confirm::Closing,
    ]
}

/// Draw every page, every tab and every dialog without a window; used by
/// `--self-check` and tests.
pub(crate) fn self_check(demo: bool) -> Result<(), String> {
    for size in SIZES {
        let ctx = egui::Context::default();
        let mut gui = RongtaGui::headless(demo);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            ..Default::default()
        };
        let draw = |gui: &mut RongtaGui| {
            // Twice, because what the first frame asks for, such as a status,
            // is there in the second.
            for _ in 0..2 {
                gui.poll_jobs();
                let mut output = ctx.run_ui(input(), |ui| gui.draw(ui));
                output.textures_delta.clear();
            }
        };
        let mut logos = Some(gui.prepare_logo_check()?);
        for (_, place) in gui.places() {
            gui.open(place);
            if matches!(place, Place::Settings(Section::Logo, _)) {
                gui.pending_logo = logos.take();
            }
            draw(&mut gui);
        }
        for confirm in questions() {
            // Not through `confirm`, because a question with nothing to ask
            // about answers itself.
            for _ in 0..2 {
                let mut output = ctx.run_ui(input(), |ui| {
                    gui.ask(ui.ctx(), &confirm);
                });
                output.textures_delta.clear();
            }
        }
        gui.toast("self-check", true);
        draw(&mut gui);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::testing::{demo_gui, draw_once, sized};
    use super::*;

    #[test]
    fn the_self_check_draws_everything() {
        self_check(true).unwrap();
    }

    /// The name in the row of pages is the heading of the page.
    #[test]
    fn a_page_is_headed_by_its_name() {
        let mut gui = demo_gui("headings");
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1180.0, 760.0));
        let size = ctx.global_style().text_styles[&egui::TextStyle::Heading].size;
        for (name, place) in gui.places() {
            gui.open(place);
            let mut output = ctx.run_ui(sized(1180.0, 760.0), |ui| gui.draw(ui));
            output.textures_delta.clear();
            gui.poll_jobs();
            let page = name.split(", ").nth(1).unwrap_or(&name);
            let headed = output.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Text(text) => {
                    let large = |s: &egui::text::LayoutSection| s.format.font_id.size == size;
                    text.galley.text() == page && text.galley.job.sections.iter().any(large)
                }
                _ => false,
            });
            assert!(headed, "{name} has no heading {page:?}");
        }
    }
}
