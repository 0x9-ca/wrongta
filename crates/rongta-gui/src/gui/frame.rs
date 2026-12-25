//! What surrounds the pages: the title row, the tabs, the printer list and
//! the messages above a page.
//!
//! A large text size makes the window small when it is measured in points: a
//! window of 900 x 560 has only 300 x 187 points at 300 %. Below
//! [`COMPACT_WIDTH`] or [`COMPACT_HEIGHT`] the tabs and the printer list
//! become two drop-down lists in one row, and every page scrolls as a whole.

use eframe::egui;
use egui::RichText;

use super::jobs::JobKey;
use super::printers::{port_line, printer_label, HEADING_LINE_SPACE};
use super::style::{apply_style, error_ui, TEXT_BODY, WARNING};
use super::{RongtaGui, Tab, APP_TITLE};

const COMPACT_WIDTH: f32 = 760.0;

const COMPACT_HEIGHT: f32 = 460.0;

/// The printer list takes at most this part of the window.
const LIST_MAX_SHARE: f32 = 0.35;

/// And each message above the page at most this part of its height.
const MESSAGE_MAX_SHARE: f32 = 0.16;

pub(super) fn is_compact(ctx: &egui::Context) -> bool {
    is_compact_size(ctx.content_rect().size())
}

pub(super) fn is_compact_size(size: egui::Vec2) -> bool {
    size.x < COMPACT_WIDTH || size.y < COMPACT_HEIGHT
}

/// A page that scrolls as a whole when it is taller than the window.
fn scroll_page<R>(ui: &mut egui::Ui, page: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::ScrollArea::vertical()
        .id_salt(("page", page))
        .auto_shrink([false, false])
        .show(ui, add)
        .inner
}

/// Something wide, such as a table, that scrolls sideways on its own where
/// the page is narrower.
pub(super) fn wide<R>(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::ScrollArea::horizontal()
        .id_salt(("wide", name))
        .show(ui, add)
        .inner
}

/// Add a control of `width` points to a row that wraps. Text fields and
/// drop-down lists shrink into the rest of a row; this moves them to the next
/// one instead, and keeps them inside the page where that is narrower.
pub(super) fn in_row<R>(
    ui: &mut egui::Ui,
    width: f32,
    add: impl FnOnce(&mut egui::Ui, f32) -> R,
) -> R {
    let width = width.min(ui.max_rect().width());
    let size = egui::vec2(width, ui.spacing().interact_size.y);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    ui.allocate_ui_with_layout(size, layout, |ui| add(ui, width))
        .inner
}

impl RongtaGui {
    pub(super) fn draw(&mut self, root: &mut egui::Ui) {
        self.save_buttons.clear();
        self.prepare_text(root.ctx());
        // A list that opens has to fit into a window that is small in points.
        // So has the text that a control shows below the pointer.
        let window = root.ctx().content_rect().size();
        root.spacing_mut().combo_height = (window.y * 0.45).min(200.0);
        let width = (window.x - 40.0).min(500.0);
        if root.ctx().global_style().spacing.tooltip_width != width {
            root.ctx()
                .all_styles_mut(|style| style.spacing.tooltip_width = width);
        }
        if self.tab != Tab::Settings || self.listed_page().is_some() {
            // A confirmation is for what is on screen now.
            self.pending_logo = None;
            self.pending_group = None;
        }
        self.refuse_drop_on_question(root.ctx());
        if is_compact(root.ctx()) {
            egui::CentralPanel::default().show(root, |ui| self.compact_window(ui));
        } else {
            egui::Panel::top("top").show(root, |ui| self.title_and_tabs(ui));
            let width = root.ctx().content_rect().width();
            egui::Panel::left("printers")
                .resizable(true)
                .default_size(270.0)
                .size_range(160.0..=(width * LIST_MAX_SHARE).max(160.0))
                .show(root, |ui| self.printers_panel(ui));
            egui::CentralPanel::default().show(root, |ui| {
                self.page_choice(ui, false);
                let height = ui.ctx().content_rect().height();
                self.messages(ui, Some((height * MESSAGE_MAX_SHARE).min(110.0)));
                let height = ui.available_height();
                match self.listed_page() {
                    Some(index) => self.show_listed_page(ui, index),
                    // Its newest entries stay in view.
                    None if self.tab == Tab::Log => self.log_page(ui, true),
                    None => scroll_page(ui, self.tab.label(), |ui| self.page(ui, height)),
                }
            });
        }

        let ctx = root.ctx().clone();
        self.refuse_unused_drop(&ctx);
        self.confirm_dialog(&ctx);
        self.toast_area(&ctx);
    }

    /// A small window is one column that scrolls as a whole, from the lists in
    /// place of the tabs and the printers down to the end of the page. At
    /// 300 % text size a bar that stayed in view would leave three lines for
    /// the page.
    fn compact_window(&mut self, ui: &mut egui::Ui) {
        let height = ui.available_height();
        let page = self.listed_page();
        scroll_page(ui, &format!("{} {page:?}", self.tab.label()), |ui| {
            self.compact_bar(ui);
            ui.separator();
            self.messages(ui, None);
            match page {
                // It scrolls itself, in an area as high as the window.
                Some(index) => {
                    let size = egui::vec2(ui.available_width(), height);
                    ui.allocate_ui(size, |ui| self.show_listed_page(ui, index));
                }
                None => self.page(ui, height),
            }
        });
    }

    /// The window's own page of the tab shown, inside an area of `height`
    /// points that scrolls.
    fn page(&mut self, ui: &mut egui::Ui, height: f32) {
        match self.tab {
            Tab::Dashboard => self.dashboard(ui),
            // It has listed pages only.
            Tab::Print => {}
            Tab::Settings => self.settings_page(ui, height),
            Tab::Status => self.status_page(ui),
            Tab::Windows => self.windows_page(ui),
            Tab::Log => self.log_page(ui, false),
        }
    }

    /// The type scale and the text size, before anything is drawn.
    fn prepare_text(&mut self, ctx: &egui::Context) {
        let body = ctx
            .global_style()
            .text_styles
            .get(&egui::TextStyle::Body)
            .map(|f| f.size);
        if body != Some(TEXT_BODY) {
            apply_style(ctx);
        }
        if self.follow_text_scale {
            self.follow_windows_text_size(ctx);
        }
        self.text_size_shortcuts(ctx);
        if self.text_size != self.text_size_applied {
            if let Some(percent) = self.text_size {
                ctx.set_zoom_factor(percent as f32 / 100.0);
            }
            self.text_size_applied = self.text_size;
        }
    }

    fn title_and_tabs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(APP_TITLE);
            ui.label(RichText::new(env!("CARGO_PKG_VERSION")).small().weak());
            self.demo_control(ui);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.refresh_button(ui);
                self.text_size_control(ui);
                ui.separator();
                // The printer that every button on the page is about.
                if let Some(p) = self.app.selected_printer() {
                    ui.add(
                        egui::Label::new(RichText::new(self.printer_name(p)).strong()).truncate(),
                    );
                }
            });
        });
        // This gap separates the title row from the tab row.
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            for tab in Tab::ALL {
                ui.selectable_value(&mut self.tab, tab, tab.label());
            }
            self.running_ui(ui);
        });
    }

    /// The row in place of the title, the tabs and the printer list.
    fn compact_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            in_row(ui, 150.0, |ui, width| {
                egui::ComboBox::from_id_salt("compact_page")
                    .selected_text(self.tab.label())
                    .width(width)
                    .truncate()
                    .show_ui(ui, |ui| {
                        for tab in Tab::ALL {
                            ui.selectable_value(&mut self.tab, tab, tab.label());
                        }
                    })
                    .response
                    .accessible_name("Page");
            });
            self.page_choice(ui, true);
            in_row(ui, 170.0, |ui, width| self.printer_choice(ui, width));
            self.refresh_button(ui);
            in_row(ui, 165.0, |ui, _| self.text_size_control(ui));
            self.demo_control(ui);
            if !self.jobs.is_idle() {
                ui.spinner();
            }
        });
    }

    /// The printer list as a drop-down list.
    fn printer_choice(&mut self, ui: &mut egui::Ui, width: f32) {
        let shown = match self.app.selected_printer() {
            Some(p) => self.printer_name(p),
            None => self.no_selection().to_string(),
        };
        let mut chosen = None;
        egui::ComboBox::from_id_salt("compact_printer")
            .selected_text(shown)
            .width(width)
            .truncate()
            .show_ui(ui, |ui| {
                for (index, printer) in self.app.printers.iter().enumerate() {
                    let selected = self.app.selected == Some(index);
                    let queues = self.known_queues_of(printer);
                    let text = printer_label(ui.style(), printer, queues.as_deref());
                    if ui.selectable_label(selected, text).clicked() {
                        chosen = Some(index);
                    }
                }
            })
            .response
            .accessible_name("Printer");
        if let Some(index) = chosen {
            self.request_select(index);
        }
    }

    /// What stands in place of a selected printer.
    fn no_selection(&self) -> &'static str {
        if self.searching() {
            "Looking for printers..."
        } else if self.app.printers.is_empty() {
            "No USB printer found"
        } else {
            "Select a printer"
        }
    }

    /// What to do on a page that needs a printer while none is selected.
    pub(super) fn no_printer_text(&self) -> &'static str {
        if self.searching() {
            "Looking for printers..."
        } else if self.app.printers.is_empty() {
            "Connect a Rongta USB printer, switch it on and press Refresh."
        } else {
            "Select a printer in the list of printers."
        }
    }

    fn refresh_button(&mut self, ui: &mut egui::Ui) {
        let enumerating = self.jobs.is_running(&JobKey::Enumerate);
        if ui
            .add_enabled(!enumerating, egui::Button::new("Refresh"))
            .on_hover_text("Looks for printers and Windows print queues again")
            .clicked()
        {
            self.refresh();
        }
    }

    /// The operations that are running now.
    fn running_ui(&self, ui: &mut egui::Ui) {
        if self.jobs.is_idle() {
            return;
        }
        ui.separator();
        ui.spinner();
        let mut running: Vec<&str> = self.jobs.running.values().map(String::as_str).collect();
        running.sort_unstable();
        ui.add(egui::Label::new(RichText::new(running.join(", ")).weak()).truncate());
    }

    fn printers_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        // The printer count appears beside the list heading, separated
        // by a thin vertical line in the dim separator colour.
        // The window title omits the count.
        ui.horizontal(|ui| {
            let title = ui.label(RichText::new("Printers").strong());
            let line = ui.add(
                egui::Separator::default()
                    .vertical()
                    .spacing(HEADING_LINE_SPACE),
            );
            let count =
                ui.label(RichText::new(format!("Total count: {}", self.app.printers.len())).weak());
            self.printers_heading = Some([title.rect, line.rect, count.rect]);
        });
        ui.separator();
        // Printers of a wrong USB ID and the ports share the rest.
        let height = (ui.available_height() * 0.6).min(260.0);
        egui::ScrollArea::vertical()
            .id_salt("printers")
            .max_height(height)
            .show(ui, |ui| self.printer_list(ui));
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("ports")
            .show(ui, |ui| {
                self.not_allowed_ui(ui);
                ui.label(RichText::new("Windows ports").strong());
                if let Err(e) = &self.windows_queues {
                    error_ui(ui, &format!("Cannot read the queues: {e}"));
                }
                for p in &self.app.printers {
                    let line = port_line(p, self.known_queues_of(p).as_deref());
                    ui.label(RichText::new(line).monospace().small());
                }
            });
    }

    fn printer_list(&mut self, ui: &mut egui::Ui) {
        if self.app.selected.is_none() {
            ui.label(RichText::new(self.no_selection()).weak());
        }
        let selected = self.app.selected;
        let mut clicked = None;
        // All entries span the column so the selection fills its width. The
        // grow atom on the right keeps the text aligned to the left.
        let width = ui.available_width();
        let mut rows = Vec::new();
        for (index, printer) in self.app.printers.iter().enumerate() {
            let queues = self.known_queues_of(printer);
            let text = printer_label(ui.style(), printer, queues.as_deref());
            let entry = egui::Button::selectable(selected == Some(index), text)
                .right_text("")
                .min_size(egui::vec2(width, 0.0));
            let response = ui.add(entry);
            rows.push((response.rect, width));
            if response.clicked() {
                clicked = Some(index);
            }
        }
        self.printer_rows = rows;
        if let Some(index) = clicked {
            self.request_select(index);
        }
    }

    /// Connected printers that this program may not use yet, with the way to
    /// allow them.
    pub(super) fn not_allowed_ui(&self, ui: &mut egui::Ui) {
        for printer in &self.not_allowed {
            ui.label(RichText::new(printer.hint()).color(WARNING));
            let id = printer.usb_id();
            if ui
                .small_button("Copy command")
                .on_hover_text("Run it in a terminal that was started as administrator")
                .clicked()
            {
                ui.ctx().copy_text(format!("wrongta-tool usb-ids add {id}"));
            }
            ui.add_space(6.0);
        }
    }

    /// What the user has to know before saving anything, and the last error.
    /// Both stay until they are dismissed. The buttons come first and a text
    /// of more than `height` points scrolls, so that a long message cannot
    /// push them, or the page, out of the window.
    fn messages(&mut self, ui: &mut egui::Ui, height: Option<f32>) {
        let area = |ui: &mut egui::Ui, name: usize, add: &mut dyn FnMut(&mut egui::Ui)| {
            match height {
                Some(height) => {
                    egui::ScrollArea::vertical()
                        .id_salt(("message", name))
                        .max_height(height)
                        .show(ui, |ui| add(ui));
                }
                None => add(ui),
            }
            ui.separator();
        };
        let mut hidden = None;
        for (index, notice) in self.notices.iter().enumerate() {
            if ui
                .small_button("Hide")
                .on_hover_text("The message stays on the Activity page")
                .clicked()
            {
                hidden = Some(index);
            }
            area(ui, index + 1, &mut |ui| {
                ui.label(RichText::new(notice).color(WARNING));
            });
        }
        if let Some(index) = hidden {
            self.notices.remove(index);
        }
        let Some(error) = self.app.last_error.clone() else {
            return;
        };
        if std::mem::take(&mut self.error_is_new) && height.is_none() {
            // The button that failed can be a long way below this.
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        ui.horizontal_wrapped(|ui| {
            if ui.small_button("Dismiss").clicked() {
                self.app.last_error = None;
            }
            if ui.small_button("Copy message").clicked() {
                ui.ctx().copy_text(error.clone());
            }
        });
        area(ui, 0, &mut |ui| error_ui(ui, &error));
    }
}
