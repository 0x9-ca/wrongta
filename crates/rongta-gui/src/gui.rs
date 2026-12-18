//! egui user interface.

use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, RichText};
use rongta_app::{default_settings_dir, App, Backend, Connection, LogKind, UsbBackend};
use rongta_escpos::{BarcodeKind, CutMode, EscPos, QrErrorCorrection};
use rongta_settings::{defs_in, Gpd, Kind, PrinterSettings, Section, SettingDef, SettingValue};
use rongta_usb::{DeviceId, UsbPrinter};

pub fn run(demo: bool) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("Rongta Printer Tool"),
        ..Default::default()
    };
    eframe::run_native(
        "Rongta Printer Tool",
        options,
        Box::new(move |cc| Ok(Box::new(RongtaGui::new(cc, demo)))),
    )
    .map_err(|e| e.to_string())
}

/// Render every page once without a window; used by `--self-check` and tests.
pub fn self_check(demo: bool) -> Result<(), String> {
    let ctx = egui::Context::default();
    let mut gui = RongtaGui::headless(demo);
    for tab in Tab::ALL {
        gui.tab = tab;
        for section in Section::ALL {
            gui.settings_section = section;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
            output.textures_delta.clear();
        }
    }
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.toast_area(ui.ctx()));
    output.textures_delta.clear();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Settings,
    Tools,
    Status,
    Windows,
    Log,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::Dashboard,
        Tab::Settings,
        Tab::Tools,
        Tab::Status,
        Tab::Windows,
        Tab::Log,
    ];
    fn label(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Settings => "Settings",
            Tab::Tools => "Tools",
            Tab::Status => "Status",
            Tab::Windows => "Windows printers",
            Tab::Log => "Activity",
        }
    }
}

struct ToolState {
    text: String,
    hex: String,
    barcode_kind: usize,
    barcode_data: String,
    barcode_height: u8,
    barcode_width: u8,
    qr_data: String,
    qr_module: u8,
    qr_ec: usize,
    feed: u8,
    cut_full: bool,
    align: usize,
    bold: bool,
    underline: u8,
    width: u8,
    height: u8,
    inverse: bool,
    logo_path: String,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            text: "Hello from rongta-tool".into(),
            hex: "1B 40 0A".into(),
            barcode_kind: 4,
            barcode_data: "1234567890".into(),
            barcode_height: 60,
            barcode_width: 2,
            qr_data: "https://github.com/0x9-ca/wrongta".into(),
            qr_module: 4,
            qr_ec: 1,
            feed: 3,
            cut_full: false,
            align: 0,
            bold: false,
            underline: 0,
            width: 1,
            height: 1,
            inverse: false,
            logo_path: String::new(),
        }
    }
}

struct Toast {
    message: String,
    ok: bool,
    at: Instant,
}

pub struct RongtaGui {
    app: App,
    backend: Box<dyn Backend>,
    tab: Tab,
    settings_section: Section,
    tools: ToolState,
    toast: Option<Toast>,
    demo: bool,
    #[allow(dead_code)]
    monitor_dll: String,
    #[allow(dead_code)]
    windows_output: String,
    ini_path: String,
}

impl RongtaGui {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self::headless_with(demo)
    }

    pub fn headless(demo: bool) -> Self {
        Self::headless_with(demo)
    }

    fn headless_with(demo: bool) -> Self {
        let backend: Box<dyn Backend> = if demo {
            Box::new(DemoBackend::new())
        } else {
            Box::new(UsbBackend)
        };
        let mut gui = RongtaGui {
            app: App::new(default_settings_dir()),
            backend,
            tab: Tab::Dashboard,
            settings_section: Section::Base,
            tools: ToolState::default(),
            toast: None,
            demo,
            monitor_dll: std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("rongta_mon.dll")))
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "rongta_mon.dll".into()),
            windows_output: String::new(),
            ini_path: "rongta-settings.ini".into(),
        };
        gui.refresh();
        gui
    }

    fn finish<T>(&mut self, result: Result<T, String>) -> Option<T> {
        match result {
            Ok(value) => {
                self.toast("Done", true);
                Some(value)
            }
            Err(e) => {
                self.toast(e, false);
                None
            }
        }
    }

    fn toast(&mut self, message: impl Into<String>, ok: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            ok,
            at: Instant::now(),
        });
    }

    fn refresh(&mut self) {
        let result = self.app.refresh(&mut *self.backend);
        let _ = self.finish(result);
    }

    fn draw(&mut self, root: &mut egui::Ui) {
        egui::Panel::top("top").show(root, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Rongta Printer Tool");
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "{} printer{}",
                        self.app.printers.len(),
                        if self.app.printers.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ))
                    .weak(),
                );
                if self.demo {
                    ui.label(RichText::new("DEMO").color(Color32::YELLOW).strong());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Refresh").clicked() {
                        self.refresh();
                    }
                    if let Some(p) = self.app.selected_printer() {
                        ui.label(
                            RichText::new(p.model.clone().unwrap_or_else(|| "Printer".into()))
                                .strong(),
                        );
                    }
                });
            });
            ui.horizontal(|ui| {
                for tab in Tab::ALL {
                    ui.selectable_value(&mut self.tab, tab, tab.label());
                }
            });
        });

        egui::Panel::left("printers")
            .resizable(true)
            .default_size(270.0)
            .show(root, |ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("Printers").strong());
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if self.app.printers.is_empty() {
                            ui.label(RichText::new("No USB printer found").weak());
                        }
                        let selected = self.app.selected;
                        let items: Vec<(usize, String)> = self
                            .app
                            .printers
                            .iter()
                            .enumerate()
                            .map(|(index, printer)| {
                                (
                                    index,
                                    format!(
                                        "{}\n{:04X}:{:04X}  {}",
                                        printer.model.clone().unwrap_or_else(|| "Unknown".into()),
                                        printer.vid,
                                        printer.pid,
                                        printer.port_name
                                    ),
                                )
                            })
                            .collect();
                        for (index, text) in items {
                            if ui.selectable_label(selected == Some(index), text).clicked() {
                                self.app.select(index);
                            }
                        }
                    });
                ui.separator();
                ui.label(RichText::new("Ports").strong());
                egui::ScrollArea::vertical()
                    .id_salt("ports")
                    .show(ui, |ui| {
                        for p in &self.app.printers {
                            ui.label(RichText::new(&p.port_name).monospace().small());
                        }
                    });
            });

        egui::CentralPanel::default().show(root, |ui| {
            if let Some(error) = self.app.last_error.clone() {
                ui.horizontal(|ui| {
                    ui.colored_label(Color32::LIGHT_RED, error);
                    if ui.small_button("dismiss").clicked() {
                        self.app.last_error = None;
                    }
                });
                ui.separator();
            }
            match self.tab {
                Tab::Dashboard => self.dashboard(ui),
                Tab::Settings => self.settings_page(ui),
                Tab::Tools => self.tools_page(ui),
                Tab::Status => self.status_page(ui),
                Tab::Windows => self.windows_page(ui),
                Tab::Log => self.log_page(ui),
            }
        });

        let ctx = root.ctx().clone();
        self.toast_area(&ctx);
    }

    fn toast_area(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        if toast.at.elapsed() > Duration::from_secs(5) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(200));
        let color = if toast.ok {
            Color32::LIGHT_GREEN
        } else {
            Color32::LIGHT_RED
        };
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.colored_label(color, &toast.message);
                });
            });
    }

    fn printer_required(&mut self) -> bool {
        if self.app.selected_printer().is_none() {
            self.toast("Select a printer first", false);
            false
        } else {
            true
        }
    }

    // -- Dashboard ------------------------------------------------------

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Dashboard");
            if self.app.selected_printer().is_none() {
                ui.label("Connect a Rongta USB printer and press Refresh.");
                return;
            }
            ui.add_space(4.0);
            egui::Grid::new("identity")
                .num_columns(2)
                .spacing([24.0, 4.0])
                .show(ui, |ui| {
                    for (label, value) in self.app.identity_lines() {
                        ui.label(RichText::new(label).strong());
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Test page").clicked() && self.printer_required() {
                    let r = self.app.print_test(&mut *self.backend);
                    let _ = self.finish(r);
                }
                if ui.button("Initialize").clicked() && self.printer_required() {
                    let r = self.app.initialize(&mut *self.backend);
                    let _ = self.finish(r);
                }
                if ui.button("Feed + cut").clicked() && self.printer_required() {
                    let r = self
                        .app
                        .feed_and_cut(&mut *self.backend, 3, CutMode::Partial);
                    let _ = self.finish(r);
                }
                if ui.button("Query status").clicked() && self.printer_required() {
                    let r = self.app.query_status(&mut *self.backend);
                    let _ = self.finish(r);
                    self.tab = Tab::Status;
                }
                if ui.button("Self test").clicked() && self.printer_required() {
                    let r = self.app.self_test(&mut *self.backend);
                    let _ = self.finish(r);
                }
            });
            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("Current settings").strong());
            for section in Section::ALL {
                let values = self.app.settings_by_section(section);
                if values.is_empty() {
                    continue;
                }
                ui.label(RichText::new(section.label()).weak());
                for (id, _label, _value) in values {
                    ui.horizontal(|ui| {
                        ui.label(format!("{id:<24}"));
                        ui.label(self.app.settings.display(id));
                    });
                }
            }
        });
    }

    // -- Settings -------------------------------------------------------

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        ui.horizontal_wrapped(|ui| {
            for section in Section::ALL {
                ui.selectable_value(&mut self.settings_section, section, section.label());
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            let enabled = self.app.selected_printer().is_some();
            if ui
                .add_enabled(enabled, egui::Button::new("Apply to printer"))
                .clicked()
                && self.printer_required()
            {
                let r = self.app.apply_settings(&mut *self.backend);
                if self.finish(r).is_some() {
                    self.sync_port_settings();
                }
            }
            if ui.add_enabled(enabled, egui::Button::new("Save")).clicked() {
                let r = self.app.save_settings();
                if self.finish(r).is_some() {
                    self.sync_port_settings();
                }
            }
            if ui.button("Load").clicked() {
                if let Some(p) = self.app.selected_printer() {
                    let port = p.port_name.clone();
                    match self.app.load_settings_for(&port) {
                        Some(settings) => {
                            self.app.settings = settings;
                            self.app.dirty = false;
                            self.toast("Loaded saved settings", true);
                        }
                        None => self.toast("No saved settings for this port", false),
                    }
                }
            }
            if ui.button("Defaults").clicked() {
                self.app.reset_settings();
            }
            if self.app.dirty {
                ui.label(RichText::new("modified").color(Color32::YELLOW));
            }
        });
        ui.horizontal(|ui| {
            ui.label("INI file");
            ui.text_edit_singleline(&mut self.ini_path);
            if ui.button("Export").clicked() {
                let path = self.ini_path.clone();
                match std::fs::write(&path, self.app.settings.to_ini()) {
                    Ok(()) => self.toast(format!("Wrote {path}"), true),
                    Err(e) => self.toast(format!("Cannot write {path}: {e}"), false),
                }
            }
            if ui.button("Import").clicked() {
                let path = self.ini_path.clone();
                match std::fs::read_to_string(&path)
                    .map_err(|e| format!("Cannot read {path}: {e}"))
                    .and_then(|text| PrinterSettings::from_ini(&text))
                {
                    Ok(settings) => {
                        self.app.settings = settings;
                        self.app.dirty = true;
                        self.toast(format!("Imported {path}"), true);
                    }
                    Err(e) => self.toast(e, false),
                }
            }
        });
        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("settings_grid")
                .num_columns(2)
                .spacing([24.0, 12.0])
                .show(ui, |ui| {
                    for def in defs_in(self.settings_section) {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(def.label).strong());
                            ui.label(RichText::new(def.help).small().weak());
                            ui.horizontal(|ui| {
                                if def.gpd != Gpd::Hidden {
                                    ui.label(
                                        RichText::new("Windows property sheet")
                                            .small()
                                            .color(Color32::from_rgb(120, 170, 220)),
                                    );
                                }
                                match def.apply {
                                    rongta_settings::Apply::EscPos => {
                                        ui.label(
                                            RichText::new("sent to printer")
                                                .small()
                                                .color(Color32::LIGHT_GREEN),
                                        );
                                    }
                                    rongta_settings::Apply::Composite => {}
                                    rongta_settings::Apply::Stored => {
                                        ui.label(
                                            RichText::new("device configuration")
                                                .small()
                                                .color(Color32::GRAY),
                                        );
                                    }
                                }
                            });
                        });
                        self.setting_widget(ui, def);
                        ui.end_row();
                    }
                });
        });
    }

    /// Mirror the settings into the port monitor's registry key so the
    /// Windows driver and the GUI see the same values.
    #[cfg(windows)]
    fn sync_port_settings(&self) {
        if let Some(printer) = self.app.selected_printer() {
            for (id, value) in self.app.settings.port_values() {
                let text = match value {
                    SettingValue::Bool(b) => {
                        if b {
                            "1".to_string()
                        } else {
                            "0".to_string()
                        }
                    }
                    SettingValue::Number(n) => n.to_string(),
                    SettingValue::Text(s) => s,
                };
                rongta_mon::registry::save_setting(&printer.port_name, id, &text);
            }
        }
    }

    #[cfg(not(windows))]
    fn sync_port_settings(&self) {}

    fn setting_widget(&mut self, ui: &mut egui::Ui, def: &SettingDef) {
        let current = self
            .app
            .settings
            .get(def.id)
            .cloned()
            .unwrap_or(SettingValue::Number(0));
        let mut changed: Option<SettingValue> = None;
        match def.kind {
            Kind::Toggle => {
                let mut on = current.as_bool();
                let label = if on { "On" } else { "Off" };
                if ui.checkbox(&mut on, label).changed() {
                    changed = Some(SettingValue::Bool(on));
                }
            }
            Kind::Enum(choices) => {
                let mut value = current.as_u32().unwrap_or(choices[0].value);
                let selected = choices
                    .iter()
                    .find(|c| c.value == value)
                    .map(|c| c.label)
                    .unwrap_or("?");
                egui::ComboBox::from_id_salt(def.id)
                    .selected_text(selected)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut value, choice.value, choice.label);
                        }
                    });
                if Some(value) != current.as_u32() {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Number {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_u32().unwrap_or(min);
                let old = value;
                if max - min > 255 {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut value)
                                .range(min..=max)
                                .speed(step.max(1) as f64),
                        );
                        if !unit.is_empty() {
                            ui.label(unit);
                        }
                    });
                } else {
                    ui.add(
                        egui::Slider::new(&mut value, min..=max)
                            .step_by(step.max(1) as f64)
                            .suffix(format!(" {unit}")),
                    );
                }
                if value != old {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Text { secret, .. } => {
                let mut text = current.as_str().unwrap_or("").to_string();
                let response = ui.add(
                    egui::TextEdit::singleline(&mut text)
                        .password(secret)
                        .desired_width(280.0),
                );
                if response.changed() {
                    changed = Some(SettingValue::Text(text));
                }
            }
        }
        if let Some(value) = changed {
            if let Err(e) = self.app.set_setting(def.id, value) {
                self.toast(e, false);
            }
        }
    }

    // -- Tools ----------------------------------------------------------

    fn tools_page(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Tools");
            ui.add_space(6.0);

            ui.group(|ui| {
                ui.label(RichText::new("Test page").strong());
                ui.horizontal(|ui| {
                    ui.label("Title");
                    ui.text_edit_singleline(&mut self.app.test_page.title);
                });
                ui.horizontal(|ui| {
                    ui.label("Subtitle");
                    ui.text_edit_singleline(&mut self.app.test_page.subtitle);
                });
                ui.horizontal(|ui| {
                    ui.label("Body");
                    ui.text_edit_multiline(&mut self.app.test_page.body);
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.app.test_page.bold, "Bold");
                    ui.checkbox(&mut self.app.test_page.align_center, "Centered");
                    ui.checkbox(&mut self.app.test_page.cut, "Cut");
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.feed)
                            .range(0..=10)
                            .prefix("feed "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.width)
                            .range(1..=8)
                            .prefix("w "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.height)
                            .range(1..=8)
                            .prefix("h "),
                    );
                });
                if ui.button("Print test page").clicked() && self.printer_required() {
                    let r = self.app.print_test(&mut *self.backend);
                    let _ = self.finish(r);
                }
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Text and formatting").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("align")
                        .selected_text(["Left", "Center", "Right"][self.tools.align])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["Left", "Center", "Right"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.align, i, *name);
                            }
                        });
                    ui.checkbox(&mut self.tools.bold, "Bold");
                    ui.checkbox(&mut self.tools.inverse, "Inverse");
                    ui.add(egui::Slider::new(&mut self.tools.width, 1..=8).text("width"));
                    ui.add(egui::Slider::new(&mut self.tools.height, 1..=8).text("height"));
                    ui.add(egui::Slider::new(&mut self.tools.underline, 0..=2).text("underline"));
                });
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.text);
                    if ui.button("Print").clicked() && self.printer_required() {
                        let mut esc = EscPos::new();
                        esc.init()
                            .align(match self.tools.align {
                                1 => rongta_escpos::Align::Center,
                                2 => rongta_escpos::Align::Right,
                                _ => rongta_escpos::Align::Left,
                            })
                            .bold(self.tools.bold)
                            .inverse(self.tools.inverse)
                            .underline(self.tools.underline)
                            .size(self.tools.width, self.tools.height)
                            .line(&self.tools.text)
                            .feed(2);
                        let data = esc.into_bytes();
                        let r = self.app.write(&mut *self.backend, &data);
                        let _ = self.finish(r);
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Barcode").strong());
                ui.horizontal(|ui| {
                    let kinds = [
                        "UPC-A", "UPC-E", "EAN13", "EAN8", "Code39", "ITF", "Codabar", "Code93",
                        "Code128",
                    ];
                    egui::ComboBox::from_id_salt("barcode_kind")
                        .selected_text(kinds[self.tools.barcode_kind])
                        .show_ui(ui, |ui| {
                            for (i, name) in kinds.iter().enumerate() {
                                ui.selectable_value(&mut self.tools.barcode_kind, i, *name);
                            }
                        });
                    ui.text_edit_singleline(&mut self.tools.barcode_data);
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_height)
                            .range(1..=255)
                            .prefix("h "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_width)
                            .range(1..=6)
                            .prefix("w "),
                    );
                    if ui.button("Print barcode").clicked() && self.printer_required() {
                        let kind = match self.tools.barcode_kind {
                            0 => BarcodeKind::UpcA,
                            1 => BarcodeKind::UpcE,
                            2 => BarcodeKind::Ean13,
                            3 => BarcodeKind::Ean8,
                            4 => BarcodeKind::Code39,
                            5 => BarcodeKind::Itf,
                            6 => BarcodeKind::Codabar,
                            7 => BarcodeKind::Code93,
                            _ => BarcodeKind::Code128,
                        };
                        let mut esc = EscPos::new();
                        esc.init()
                            .barcode(
                                kind,
                                self.tools.barcode_data.as_bytes(),
                                self.tools.barcode_height,
                                self.tools.barcode_width,
                            )
                            .feed(2);
                        let data = esc.into_bytes();
                        let r = self.app.write(&mut *self.backend, &data);
                        let _ = self.finish(r);
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("QR code").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.qr_data);
                    ui.add(egui::Slider::new(&mut self.tools.qr_module, 1..=16).text("module"));
                    egui::ComboBox::from_id_salt("qr_ec")
                        .selected_text(["L", "M", "Q", "H"][self.tools.qr_ec])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["L", "M", "Q", "H"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.qr_ec, i, *name);
                            }
                        });
                    if ui.button("Print QR").clicked() && self.printer_required() {
                        let ec = match self.tools.qr_ec {
                            0 => QrErrorCorrection::Low,
                            1 => QrErrorCorrection::Medium,
                            2 => QrErrorCorrection::Quartile,
                            _ => QrErrorCorrection::High,
                        };
                        let mut esc = EscPos::new();
                        esc.init()
                            .qr(self.tools.qr_data.as_bytes(), self.tools.qr_module, ec)
                            .feed(2);
                        let data = esc.into_bytes();
                        let r = self.app.write(&mut *self.backend, &data);
                        let _ = self.finish(r);
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Feed and cut").strong());
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.tools.feed, 0..=10).text("feed"));
                    ui.checkbox(&mut self.tools.cut_full, "Full cut");
                    if ui.button("Feed + cut").clicked() && self.printer_required() {
                        let mode = if self.tools.cut_full {
                            CutMode::Full
                        } else {
                            CutMode::Partial
                        };
                        let r = self
                            .app
                            .feed_and_cut(&mut *self.backend, self.tools.feed, mode);
                        let _ = self.finish(r);
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Raw data").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.hex);
                    if ui.button("Send hex").clicked() && self.printer_required() {
                        let hex = self.tools.hex.clone();
                        let r = self.app.send_hex(&mut *self.backend, &hex);
                        let _ = self.finish(r);
                    }
                    if ui.button("Send text").clicked() && self.printer_required() {
                        let text = self.tools.text.clone();
                        let r = self.app.send_text(&mut *self.backend, &text);
                        let _ = self.finish(r);
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Logo").strong());
                ui.horizontal(|ui| {
                    ui.label("Image file");
                    ui.text_edit_singleline(&mut self.tools.logo_path);
                    if ui.button("Print logo").clicked() && self.printer_required() {
                        let path = self.tools.logo_path.clone();
                        match logo_escpos(&path, self.app.settings.get_u32("paper_width")) {
                            Ok(data) => {
                                let r = self.app.write(&mut *self.backend, &data);
                                let _ = self.finish(r);
                            }
                            Err(e) => self.toast(e, false),
                        }
                    }
                });
            });
        });
    }

    // -- Status ---------------------------------------------------------

    fn status_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Status");
        ui.horizontal(|ui| {
            if ui.button("Query status").clicked() && self.printer_required() {
                let r = self.app.query_status(&mut *self.backend);
                let _ = self.finish(r);
            }
        });
        ui.separator();
        let Some(report) = self.app.status else {
            ui.label("No status queried yet.");
            return;
        };
        let flag = |ui: &mut egui::Ui, on: bool, text: &str| {
            if on {
                ui.colored_label(Color32::LIGHT_RED, text);
            } else {
                ui.colored_label(Color32::LIGHT_GREEN, format!("{text}: ok"));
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
                    ui.colored_label(
                        if report.printer.online {
                            Color32::LIGHT_GREEN
                        } else {
                            Color32::LIGHT_RED
                        },
                        if report.printer.online {
                            "online"
                        } else {
                            "offline"
                        },
                    );
                    flag(ui, report.printer.waiting_recovery, "waiting recovery");
                    flag(ui, report.printer.feed_button, "feed button");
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

    // -- Windows integration --------------------------------------------

    fn windows_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Windows printers");
        ui.label(
            "Install the port monitor and the UniDrv driver, then create one normal Windows \
             print queue per connected printer. Every setting from the Settings page is also \
             exposed in the Windows printer property sheets.",
        );
        ui.separator();
        ui.label(RichText::new("Driver variants").strong());
        egui::Grid::new("driver_variants")
            .num_columns(4)
            .spacing([18.0, 2.0])
            .show(ui, |ui| {
                for variant in rongta_driver::DRIVER_VARIANTS {
                    ui.label(variant.name);
                    ui.label(format!("{} mm", variant.paper_width_mm));
                    ui.label(format!("{} dpi", variant.dpi));
                    ui.label(format!("{} dots", variant.max_dots));
                    ui.end_row();
                }
            });
        ui.label(format!(
            "{} setting(s) of this printer are exposed in the Windows property sheets.",
            self.app.settings.gpd_features().len()
        ));
        ui.separator();
        #[cfg(windows)]
        {
            ui.horizontal(|ui| {
                let registered = rongta_driver::install::monitor_registered();
                ui.label("Port monitor:");
                ui.colored_label(
                    if registered {
                        Color32::LIGHT_GREEN
                    } else {
                        Color32::LIGHT_RED
                    },
                    if registered {
                        "installed"
                    } else {
                        "not installed"
                    },
                );
            });
            ui.horizontal(|ui| {
                ui.label("Monitor DLL");
                ui.text_edit_singleline(&mut self.monitor_dll);
                if ui.button("Install port monitor").clicked() {
                    let dll = std::path::PathBuf::from(self.monitor_dll.clone());
                    match rongta_driver::install::install_monitor(&dll) {
                        Ok(()) => {
                            self.windows_output =
                                format!("installed port monitor from {}", dll.display());
                            self.toast("Port monitor installed", true);
                        }
                        Err(e) => {
                            self.windows_output = e.clone();
                            self.toast(e, false);
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("Install driver + create queues").clicked() {
                    if !rongta_driver::install::monitor_registered() {
                        self.toast("Install the port monitor first", false);
                        return;
                    }
                    let printers = self.app.printers.clone();
                    let settings: Vec<PrinterSettings> = printers
                        .iter()
                        .map(|p| self.app.load_settings_for(&p.port_name).unwrap_or_default())
                        .collect();
                    let report = rongta_driver::install::install_all(None, &printers, |printer| {
                        printers
                            .iter()
                            .position(|p| p.port_name == printer.port_name)
                            .and_then(|i| settings.get(i).cloned())
                            .unwrap_or_default()
                    });
                    self.windows_output = report.summary();
                    self.toast(
                        if report.ok() {
                            "Windows printers installed"
                        } else {
                            "Installation had errors"
                        },
                        report.ok(),
                    );
                }
                if ui.button("List queues").clicked() {
                    match rongta_driver::install::list_queues() {
                        Ok(queues) => {
                            self.windows_output = if queues.is_empty() {
                                "no Rongta queues".into()
                            } else {
                                queues.join("\n")
                            };
                        }
                        Err(e) => self.windows_output = e,
                    }
                }
                if ui.button("Remove all Rongta queues").clicked() {
                    match rongta_driver::install::remove_all_queues() {
                        Ok(removed) => {
                            self.windows_output = format!("removed {} queue(s)", removed.len());
                        }
                        Err(e) => self.windows_output = e,
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    ui.label(RichText::new(&self.windows_output).monospace());
                });
        }
        #[cfg(not(windows))]
        {
            ui.label(
                RichText::new("This page is available in the Windows build only.")
                    .color(Color32::YELLOW),
            );
            ui.label("The GUI and the settings pages work on every platform; driver and queue installation needs Windows.");
        }
    }

    // -- Log ------------------------------------------------------------

    fn log_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Activity");
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.app.log.clear();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for entry in &self.app.log {
                    let color = match entry.kind {
                        LogKind::Error => Color32::LIGHT_RED,
                        LogKind::Success => Color32::LIGHT_GREEN,
                        LogKind::Sent => Color32::LIGHT_BLUE,
                        LogKind::Received => Color32::LIGHT_YELLOW,
                        LogKind::Info => Color32::GRAY,
                    };
                    ui.colored_label(color, &entry.message);
                }
            });
    }
}

impl eframe::App for RongtaGui {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// Convert an image file into an ESC/POS raster command.
fn logo_escpos(path: &str, paper_width_mm: u32) -> Result<Vec<u8>, String> {
    if path.trim().is_empty() {
        return Err("Choose an image file first".into());
    }
    let img = image::open(path).map_err(|e| format!("cannot read {path}: {e}"))?;
    let max_width: u32 = match paper_width_mm {
        58 => 384,
        76 => 512,
        _ => 576,
    };
    let img = if img.width() > max_width {
        img.resize(max_width, u32::MAX, image::imageops::FilterType::Nearest)
    } else {
        img
    };
    let gray = img.to_luma8();
    let width_bytes = gray.width().div_ceil(8) as u16;
    let mut data = Vec::with_capacity(width_bytes as usize * gray.height() as usize);
    for y in 0..gray.height() {
        for bx in 0..width_bytes {
            let mut byte = 0u8;
            for bit in 0..8u8 {
                let x = bx as u32 * 8 + bit as u32;
                if x < gray.width() {
                    let pixel = gray.get_pixel(x, y)[0];
                    if pixel < 128 {
                        byte |= 0x80 >> bit;
                    }
                }
            }
            data.push(byte);
        }
    }
    let mut esc = EscPos::new();
    esc.init()
        .align(rongta_escpos::Align::Center)
        .raster(width_bytes, gray.height() as u16, &data)
        .feed(3);
    Ok(esc.into_bytes())
}

// ---------------------------------------------------------------------------
// Demo backend
// ---------------------------------------------------------------------------

struct DemoBackend {
    printers: Vec<UsbPrinter>,
}

impl DemoBackend {
    fn new() -> Self {
        let make = |serial: &str, model: &str, vid: u16, pid: u16| {
            let id = DeviceId::Serial(serial.to_string());
            UsbPrinter {
                port_name: id.port_name(),
                id,
                path: format!(
                    r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#{serial}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
                ),
                instance: serial.to_string(),
                vid,
                pid,
                manufacturer: Some("Rongta".into()),
                model: Some(model.into()),
                serial: Some(serial.into()),
            }
        };
        DemoBackend {
            printers: vec![
                make("DEMO0001", "RP80", 0x0dd4, 0x0285),
                make("DEMO0002", "RP80", 0x0dd4, 0x0285),
                make("DEMO0003", "RP58", 0x0fe6, 0x811e),
            ],
        }
    }
}

impl Backend for DemoBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        Ok(Box::new(DemoConnection {
            path: printer.path.clone(),
        }))
    }
}

struct DemoConnection {
    path: String,
}

impl Connection for DemoConnection {
    fn write_all(&mut self, _data: &[u8]) -> Result<(), String> {
        Ok(())
    }
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        let request = data.last().copied().unwrap_or(0);
        Ok(vec![match request {
            1 => 0x18,
            2 => 0x00,
            3 => 0x00,
            4 => 0x60,
            _ => 0x00,
        }])
    }
    fn device_path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_settings::{PrinterSettings, SETTING_DEFS};

    #[test]
    fn every_page_renders_headless() {
        self_check(true).unwrap();
    }

    #[test]
    fn setting_table_is_visible_to_the_ui() {
        // Every definition must be renderable, i.e. have a value in defaults.
        let settings = PrinterSettings::default();
        for def in SETTING_DEFS {
            assert!(settings.get(def.id).is_some(), "no default for {}", def.id);
        }
    }

    #[test]
    fn logo_rejects_empty_path() {
        assert!(logo_escpos("", 80).is_err());
    }
}
