//! The Tools tab.

use eframe::egui;
use egui::RichText;

use rongta_escpos::{BarcodeKind, CutMode, EscPos, QrErrorCorrection};
use rongta_image::logo;

use super::jobs::DeviceOp;
use super::RongtaGui;

pub(super) struct ToolState {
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
    pub(super) logo_path: String,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            text: "Hello from wrongta-tool".into(),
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

const BARCODE_KINDS: [(&str, BarcodeKind); 9] = [
    ("UPC-A", BarcodeKind::UpcA),
    ("UPC-E", BarcodeKind::UpcE),
    ("EAN13", BarcodeKind::Ean13),
    ("EAN8", BarcodeKind::Ean8),
    ("Code39", BarcodeKind::Code39),
    ("ITF", BarcodeKind::Itf),
    ("Codabar", BarcodeKind::Codabar),
    ("Code93", BarcodeKind::Code93),
    ("Code128", BarcodeKind::Code128),
];

impl RongtaGui {
    pub(super) fn tools_page(&mut self, ui: &mut egui::Ui) {
        let ready = self.device_ready();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Tools");
                if self.selected_busy() {
                    ui.spinner();
                }
            });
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
                if ui
                    .add_enabled(ready, egui::Button::new("Print test page"))
                    .clicked()
                {
                    let page = self.app.test_page.clone();
                    self.start_device_op("Test page", DeviceOp::PrintTest(page));
                }
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Text and formatting").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("align")
                        .selected_text(["Left", "Center", "Right"][self.tools.align.min(2)])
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
                    if ui.add_enabled(ready, egui::Button::new("Print")).clicked() {
                        let data = self.text_escpos();
                        self.start_device_op("Print text", DeviceOp::Write(data));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Barcode").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("barcode_kind")
                        .selected_text(BARCODE_KINDS[self.tools.barcode_kind.min(8)].0)
                        .show_ui(ui, |ui| {
                            for (i, (name, _)) in BARCODE_KINDS.iter().enumerate() {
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
                    if ui
                        .add_enabled(ready, egui::Button::new("Print barcode"))
                        .clicked()
                    {
                        match self.barcode_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print barcode", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("Barcode: {e}")),
                        }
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
                        .selected_text(["L", "M", "Q", "H"][self.tools.qr_ec.min(3)])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["L", "M", "Q", "H"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.qr_ec, i, *name);
                            }
                        });
                    if ui
                        .add_enabled(ready, egui::Button::new("Print QR"))
                        .clicked()
                    {
                        match self.qr_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print QR code", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("QR code: {e}")),
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Feed and cut").strong());
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.tools.feed, 0..=10).text("feed"));
                    ui.checkbox(&mut self.tools.cut_full, "Full cut");
                    if ui
                        .add_enabled(ready, egui::Button::new("Feed + cut"))
                        .clicked()
                    {
                        let mode = if self.tools.cut_full {
                            CutMode::Full
                        } else {
                            CutMode::Partial
                        };
                        let feed = self.tools.feed;
                        self.start_device_op("Feed + cut", DeviceOp::FeedCut { feed, mode });
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Raw data").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.hex);
                    if ui
                        .add_enabled(ready, egui::Button::new("Send hex"))
                        .clicked()
                    {
                        let hex = self.tools.hex.clone();
                        self.start_device_op("Send hex", DeviceOp::SendHex(hex));
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Send text"))
                        .clicked()
                    {
                        let text = self.tools.text.clone().into_bytes();
                        self.start_device_op("Send text", DeviceOp::Write(text));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Logo").strong());
                ui.horizontal(|ui| {
                    ui.label("Image file");
                    ui.text_edit_singleline(&mut self.tools.logo_path);
                    if ui
                        .add_enabled(ready, egui::Button::new("Print logo"))
                        .clicked()
                    {
                        let path = self.tools.logo_path.clone();
                        if path.trim().is_empty() {
                            self.toast("Choose an image file first", false);
                        } else {
                            let paper_width_mm = self.app.settings.get_u32("paper_width");
                            self.start_device_op(
                                "Print logo",
                                DeviceOp::Logo {
                                    path,
                                    paper_width_mm,
                                },
                            );
                        }
                    }
                });
                ui.label(
                    RichText::new(format!(
                        "Transparent areas print white. Images are scaled to the paper width; \
                         at most {} dots tall.",
                        logo::MAX_LOGO_ROWS
                    ))
                    .small()
                    .weak(),
                );
            });
        });
    }

    fn text_escpos(&self) -> Vec<u8> {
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
        esc.into_bytes()
    }

    fn barcode_escpos(&self) -> Result<Vec<u8>, String> {
        let kind = BARCODE_KINDS[self.tools.barcode_kind.min(BARCODE_KINDS.len() - 1)].1;
        let mut esc = EscPos::new();
        esc.init();
        esc.barcode(
            kind,
            self.tools.barcode_data.as_bytes(),
            self.tools.barcode_height,
            self.tools.barcode_width,
        )
        .map_err(|e| e.to_string())?
        .feed(2);
        Ok(esc.into_bytes())
    }

    fn qr_escpos(&self) -> Result<Vec<u8>, String> {
        let ec = match self.tools.qr_ec {
            0 => QrErrorCorrection::Low,
            1 => QrErrorCorrection::Medium,
            2 => QrErrorCorrection::Quartile,
            _ => QrErrorCorrection::High,
        };
        let mut esc = EscPos::new();
        esc.init();
        esc.qr(self.tools.qr_data.as_bytes(), self.tools.qr_module, ec)
            .map_err(|e| e.to_string())?
            .feed(2);
        Ok(esc.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::demo_gui;

    #[test]
    fn barcode_and_qr_errors_are_reported() {
        let mut gui = demo_gui("codes");
        gui.tools.qr_data.clear();
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "x".repeat(rongta_escpos::QR_MAX_DATA + 1);
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "hello".into();
        assert!(gui.qr_escpos().is_ok());
        // EAN-13 needs digits.
        gui.tools.barcode_kind = 2;
        gui.tools.barcode_data = "not digits".into();
        assert!(gui.barcode_escpos().is_err());
        gui.tools.barcode_kind = 8;
        gui.tools.barcode_data = "ABC-123".into();
        assert!(gui.barcode_escpos().is_ok());
    }
}
