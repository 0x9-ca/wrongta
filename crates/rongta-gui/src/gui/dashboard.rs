//! The Dashboard tab.

use eframe::egui;
use egui::RichText;

use rongta_app::{App, TestPage};
use rongta_escpos::CutMode;
use rongta_settings::{Kind, Section};

use super::frame::{is_compact, wide};
use super::jobs::{DeviceOp, JobKey};
use super::printers::port_line;
use super::queue_panel::QueueView;
use super::style::{error_ui, warning_ui};
use super::{RongtaGui, Tab};

/// One row of the Dashboard's Current settings table.
#[derive(Debug, PartialEq, Eq)]
struct SettingRow {
    /// The setting's name in plain words.
    name: &'static str,
    value: String,
    /// The unit of a number (mm, lines, ...), else empty.
    unit: &'static str,
}

/// The rows of one section of the Current settings table: the same settings
/// and values the Dashboard listed before (queue settings are shown under
/// Windows queue settings instead), named in plain words, with a number's
/// unit in a column of its own.
fn setting_rows(app: &App, section: Section) -> Vec<SettingRow> {
    app.settings_by_section(section)
        .into_iter()
        .filter(|(id, _, _)| !rongta_settings::in_queue(id))
        .map(
            |(id, label, value)| match rongta_settings::def(id).map(|d| &d.kind) {
                Some(&(Kind::Number { unit, .. } | Kind::Signed { unit, .. }))
                    if !unit.is_empty() =>
                {
                    SettingRow {
                        name: label,
                        value: value.to_string(),
                        unit,
                    }
                }
                _ => SettingRow {
                    name: label,
                    value: app.settings.display(id),
                    unit: "",
                },
            },
        )
        .collect()
}

/// The Dashboard's Current settings: one table per section, all with the
/// same columns (setting, value, unit). Returns each section's column x.
fn current_settings_table(ui: &mut egui::Ui, app: &App) -> Vec<[f32; 3]> {
    let sections: Vec<(&'static str, &'static str, Vec<SettingRow>)> = Section::ALL
        .into_iter()
        .map(|section| (section.label(), section.key(), setting_rows(app, section)))
        .filter(|(_, _, rows)| !rows.is_empty())
        .collect();
    settings_table_ui(ui, &sections)
}

/// The header of the settings table.
fn table_header() -> [RichText; 3] {
    [
        RichText::new("Setting").weak(),
        RichText::new("Value").weak(),
        RichText::new("Unit").weak(),
    ]
}

/// The width of one line of `text` at the current font and zoom.
fn text_width(ui: &egui::Ui, text: RichText) -> f32 {
    egui::WidgetText::from(text)
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
}

/// The sections of a settings table with ONE set of column widths, like one
/// real table: each column is as wide as its widest cell (the header
/// included) across all sections, measured every frame from the text shown,
/// so another printer's longer names, values or units widen the columns and
/// they still line up. Nothing is assumed from a model
/// or a paper width. Returns the left x of each column in every section.
fn settings_table_ui(
    ui: &mut egui::Ui,
    sections: &[(&'static str, &'static str, Vec<SettingRow>)],
) -> Vec<[f32; 3]> {
    let mut widths = [0.0f32; 3];
    let mut widen = |ui: &egui::Ui, cells: [RichText; 3]| {
        for (width, text) in widths.iter_mut().zip(cells) {
            *width = width.max(text_width(ui, text));
        }
    };
    widen(ui, table_header());
    for (_, _, rows) in sections {
        for row in rows {
            widen(
                ui,
                [
                    RichText::new(row.name),
                    RichText::new(row.value.as_str()),
                    RichText::new(row.unit),
                ],
            );
        }
    }
    let mut columns = Vec::new();
    for (label, key, rows) in sections {
        ui.add_space(4.0);
        ui.label(RichText::new(*label).strong());
        let mut xs = [0.0f32; 3];
        egui::Grid::new(("current-settings", *key))
            .num_columns(3)
            .striped(true)
            .spacing([24.0, 4.0])
            .show(ui, |ui| {
                for (index, text) in table_header().into_iter().enumerate() {
                    xs[index] = table_cell(ui, widths[index], text);
                }
                ui.end_row();
                for row in rows {
                    table_cell(ui, widths[0], RichText::new(row.name));
                    table_cell(ui, widths[1], RichText::new(row.value.as_str()));
                    table_cell(ui, widths[2], RichText::new(row.unit));
                    ui.end_row();
                }
            });
        columns.push(xs);
    }
    columns
}

/// One cell of the settings table, exactly `width` wide, its text on one
/// line. Returns the cell's left x.
fn table_cell(ui: &mut egui::Ui, width: f32, text: RichText) -> f32 {
    // As high as the text, because the grid paints its stripes by the height
    // that a cell asks for.
    ui.allocate_ui_with_layout(
        egui::vec2(width, ui.text_style_height(&egui::TextStyle::Body)),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.add(egui::Label::new(text).extend());
        },
    )
    .response
    .rect
    .left()
}

/// The settings that Windows keeps with the queue, named as on the Windows
/// queue settings tab.
fn queue_table(ui: &mut egui::Ui, view: &QueueView) {
    egui::Grid::new("dashboard_queue")
        .num_columns(2)
        .striped(true)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            for f in &view.ticket.features {
                ui.label(f.label.as_str());
                ui.label(f.option_label(view.ticket.selected(f.id).unwrap_or("")));
                ui.end_row();
            }
            for (id, value) in view.props.iter().flat_map(|props| &props.values) {
                ui.label(rongta_settings::def(id).map_or(*id, |def| def.label));
                ui.label(rongta_app::printer_props::value_label(value));
                ui.end_row();
            }
        });
}

impl RongtaGui {
    /// As elsewhere in the program, the Dashboard Port row shows the USB port
    /// and Windows printer name, for example "USB003  ReceiptPrinter_2".
    /// The generated port name remains the internal printer key.
    fn identity_rows(&self) -> Vec<(&'static str, String)> {
        let port = self
            .app
            .selected_printer()
            .map(|p| port_line(p, self.known_queues_of(p).as_deref()));
        self.app
            .identity_lines()
            .into_iter()
            .map(|(label, value)| match (&port, label) {
                (Some(port), "Port") => (label, port.clone()),
                _ => (label, value),
            })
            .collect()
    }

    pub(super) fn dashboard(&mut self, ui: &mut egui::Ui) {
        if self.queue_panel.queue.is_none() && !self.jobs.is_running(&JobKey::Queue) {
            self.queue_refresh();
        }
        ui.heading("Dashboard");
        let Some(printer) = self.app.selected_printer() else {
            ui.label(self.no_printer_text());
            self.not_allowed_ui(ui);
            let missing = self.app.printers.is_empty() && !self.searching();
            if missing && ui.button("Why is my printer not found?").clicked() {
                self.open_help();
            }
            return;
        };
        if is_compact(ui.ctx()) {
            // Otherwise the printer list shows them.
            self.not_allowed_ui(ui);
        }
        if printer.serial_conflict {
            warning_ui(
                ui,
                "Duplicate serial number",
                "Another connected printer reports the same serial number. This printer \
                     is identified by its USB port; keep it plugged into the same port.",
            );
        }
        ui.add_space(4.0);
        wide(ui, "identity", |ui| {
            egui::Grid::new("identity")
                .num_columns(2)
                .spacing([24.0, 4.0])
                .show(ui, |ui| {
                    for (label, value) in self.identity_rows() {
                        ui.label(RichText::new(label).strong());
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
        });
        ui.add_space(10.0);
        let ready = self.device_ready();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("Test page"))
                .on_hover_text("Prints a short page, to see whether the printer prints")
                .clicked()
            {
                self.start_device_op("Test page", DeviceOp::PrintTest(TestPage::default()));
            }
            if ui
                .add_enabled(ready, egui::Button::new("Initialize"))
                .on_hover_text(
                    "Sets the printer back to its own settings, for example after a print that \
                     left it with large letters",
                )
                .clicked()
            {
                self.start_device_op("Initialize", DeviceOp::Initialize);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Feed and cut"))
                .clicked()
            {
                self.start_device_op(
                    "Feed and cut",
                    DeviceOp::FeedCut {
                        feed: 3,
                        mode: CutMode::Partial,
                    },
                );
            }
            if ui
                .add_enabled(ready, egui::Button::new("Query status"))
                .on_hover_text("Asks the printer whether it is ready and has paper")
                .clicked()
            {
                self.start_device_op("Query status", DeviceOp::QueryStatus);
                self.open_own_page(Tab::Status);
            }
            if ui
                .add_enabled(ready, egui::Button::new("Self test"))
                .on_hover_text("The printer prints a page with the settings stored in it")
                .clicked()
            {
                self.start_device_op("Self test", DeviceOp::SelfTest);
            }
            if self.selected_busy() {
                ui.spinner();
            }
        });
        ui.add_space(10.0);
        ui.separator();
        ui.label(RichText::new("Current settings").strong());
        self.current_settings_columns = wide(ui, "current-settings", |ui| {
            current_settings_table(ui, &self.app)
        });
        ui.add_space(6.0);
        ui.label(RichText::new("Windows queue settings").strong());
        match &self.queue_panel.view {
            Some(Ok(view)) => {
                ui.label(RichText::new(view.queue.as_str()).weak());
                wide(ui, "queue-settings", |ui| queue_table(ui, view));
                if let Err(e) = &view.props {
                    error_ui(ui, e.as_str());
                }
            }
            Some(Err(e)) => {
                error_ui(ui, e.as_str());
            }
            None => match &self.queue_panel.queue {
                Some(Err(e)) => {
                    ui.label(RichText::new(e.as_str()).weak());
                }
                Some(Ok(None)) => {
                    ui.label(RichText::new("This printer has no Windows print queue.").weak());
                }
                _ => {
                    ui.spinner();
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::JobOutput;
    use super::super::testing::{demo_gui, draw_once, on_usb_ports, rongta_queue, sized};
    use super::*;

    /// The Dashboard Port line displays the USB port and Windows printer
    /// name. The generated port name stays internal.
    #[test]
    fn the_dashboard_port_line_names_the_usb_port_and_the_windows_printer() {
        let mut gui = demo_gui("portline");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        gui.app.selected = Some(1);
        let rows = gui.identity_rows();
        let port = rows
            .iter()
            .find(|(label, _)| *label == "Port")
            .map(|(_, v)| v.clone());
        assert_eq!(
            port.as_deref(),
            Some("USB003  ReceiptPrinter_2"),
            "{rows:?}"
        );
        assert!(
            rows.iter().all(|(_, v)| !v.starts_with("RongtaUSB PORT")),
            "{rows:?}"
        );
    }

    /// The Current settings sections share one set of
    /// column widths, each as wide as the widest entry of its column across
    /// all sections, measured from the text (a printer with longer names,
    /// values or units widens them and they still line up).
    #[test]
    fn the_current_settings_columns_line_up_across_sections() {
        let mut gui = demo_gui("columns");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(Vec::new())),
        );
        gui.app.selected = Some(0);
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        let demo = gui.current_settings_columns.clone();
        assert!(demo.len() >= 2, "{demo:?}");
        for c in &demo {
            for k in 0..3 {
                assert!((c[k] - demo[0][k]).abs() < 0.5, "demo data: {demo:?}");
            }
        }
        let short = vec![(
            "Base",
            "base",
            vec![SettingRow {
                name: "Speed",
                value: "3".into(),
                unit: "mm",
            }],
        )];
        let long = vec![
            (
                "Base",
                "base",
                vec![SettingRow {
                    name: "Speed",
                    value: "3".into(),
                    unit: "mm",
                }],
            ),
            (
                "Another model",
                "another",
                vec![SettingRow {
                    name: "A much longer setting name of another printer model",
                    value: "a value text that is far longer than any RP332 value".into(),
                    unit: "dots per millimetre",
                }],
            ),
        ];
        let mut short_columns = Vec::new();
        let mut long_columns = Vec::new();
        let mut output = ctx.run_ui(sized(1920.0, 1080.0), |ui| {
            short_columns = settings_table_ui(ui, &short)
        });
        output.textures_delta.clear();
        let mut output = ctx.run_ui(sized(1920.0, 1080.0), |ui| {
            long_columns = settings_table_ui(ui, &long)
        });
        output.textures_delta.clear();
        assert_eq!(long_columns.len(), 2);
        for k in 0..3 {
            assert!(
                (long_columns[0][k] - long_columns[1][k]).abs() < 0.5,
                "{long_columns:?}"
            );
        }
        // The columns grow to the longest entry.
        assert!(
            long_columns[0][1] - long_columns[0][0]
                > short_columns[0][1] - short_columns[0][0] + 100.0
        );
        assert!(
            long_columns[0][2] - long_columns[0][1]
                > short_columns[0][2] - short_columns[0][1] + 100.0
        );
    }

    /// A stripe lies behind the whole text of its row and behind no other.
    #[test]
    fn the_stripes_of_a_table_match_its_rows() {
        let mut gui = demo_gui("stripes");
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1180.0, 2400.0));
        let mut output = ctx.run_ui(sized(1180.0, 2400.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        let colour = ctx.global_style().visuals.faint_bg_color;
        let (mut stripes, mut texts) = (Vec::new(), Vec::new());
        for shape in &output.shapes {
            match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == colour => stripes.push(rect.rect),
                egui::Shape::Text(text) => texts.push(text.visual_bounding_rect()),
                _ => {}
            }
        }
        assert!(stripes.len() > 10);
        for stripe in stripes {
            let inside: Vec<_> = texts.iter().filter(|t| t.intersects(stripe)).collect();
            assert!(!inside.is_empty());
            for text in inside {
                assert!(stripe.expand(0.5).contains_rect(*text), "{text:?} {stripe:?}");
            }
        }
    }

    /// Without a printer the page leads on to the one that finds out why.
    #[test]
    fn a_missing_printer_leads_to_the_help_page() {
        let mut gui = demo_gui("no_printer");
        let user = crate::pages::testing::User::new(1180.0, 760.0);
        let question = "Why is my printer not found?";
        let shown = |gui: &mut RongtaGui, press: bool| {
            let mut page = |ui: &mut egui::Ui| {
                gui.draw(ui);
                Vec::new()
            };
            if press {
                user.click(question, &mut page);
            }
            user.find(question, &mut page).is_some()
        };
        assert!(!shown(&mut gui, false));
        gui.printers_read("Refresh", Vec::new());
        assert!(shown(&mut gui, false));
        shown(&mut gui, true);
        assert_eq!(gui.tab, Tab::Status);
        assert!(gui.listed_page().is_some());
    }

    #[test]
    fn the_dashboard_shows_current_settings_as_a_table() {
        let mut gui = demo_gui("dashtable");
        // The same settings as before: every section setting that is not a
        // queue setting, each once.
        let mut shown = 0;
        for section in Section::ALL {
            let rows = setting_rows(&gui.app, section);
            let before: Vec<&str> = gui
                .app
                .settings_by_section(section)
                .into_iter()
                .filter(|(id, _, _)| !rongta_settings::in_queue(id))
                .map(|(_, label, _)| label)
                .collect();
            assert_eq!(rows.iter().map(|r| r.name).collect::<Vec<_>>(), before);
            shown += rows.len();
        }
        assert!(shown > 0);
        // A number with a unit: the value and the unit in their own columns,
        // together the text the Dashboard showed before.
        let label = rongta_settings::def("black_mark_length")
            .expect("def")
            .label;
        let row = setting_rows(&gui.app, Section::BlackMark)
            .into_iter()
            .find(|r| r.name == label)
            .expect("black mark length row");
        assert_eq!(row.unit, "mm");
        assert_eq!(
            format!("{} {}", row.value, row.unit),
            gui.app.settings.display("black_mark_length")
        );
        // It draws.
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
    }
}
