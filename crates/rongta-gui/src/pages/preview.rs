//! The layout preview: a picture of what a byte stream prints.

use eframe::egui;
use rongta_escpos::render::{render, Options};
use rongta_escpos::Bitmap;

/// Draws a byte stream and keeps the picture until the stream changes.
#[derive(Default)]
pub(crate) struct Preview {
    /// The stream and paper width shown.
    shown: Option<(Vec<u8>, u16)>,
    picture: Option<egui::TextureHandle>,
    notes: Vec<String>,
    paper_mm: usize,
}

/// Dots per millimetre at 203 dpi.
const DOTS_PER_MM: usize = 8;

impl Preview {
    /// Show `data` on paper with `width_dots` printable dots, scaled down to
    /// the available width.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, data: &[u8], width_dots: u16) {
        if self.shown.as_ref().is_none_or(|(d, w)| d != data || *w != width_dots) {
            self.draw(ui.ctx(), data, width_dots);
            self.shown = Some((data.to_vec(), width_dots));
        }
        ui.label(egui::RichText::new("Layout preview. The printer's own letters look different.").small());
        if let Some(picture) = &self.picture {
            let size = picture.resolution_vec2();
            let scale = (ui.available_width() / size.x).min(1.0);
            egui::Frame::new().fill(egui::Color32::WHITE).inner_margin(4.0).show(ui, |ui| {
                ui.add(egui::Image::new((picture.id(), size * scale)).alt_text("Preview of the printout"));
            });
            ui.label(egui::RichText::new(format!("Paper length about {} mm", self.paper_mm)).small());
        } else if self.notes.is_empty() {
            ui.label("Nothing would be printed.");
        }
        for note in &self.notes {
            ui.label(egui::RichText::new(note).small());
        }
    }

    fn draw(&mut self, ctx: &egui::Context, data: &[u8], width_dots: u16) {
        self.picture = None;
        self.paper_mm = 0;
        let options = Options { width_dots, ..Options::default() };
        match render(data, &options) {
            Ok(page) => {
                self.notes = page.notes().iter().map(ToString::to_string).collect();
                self.paper_mm = page.paper_dots().div_ceil(DOTS_PER_MM);
                self.picture = image(page.bitmap(), ctx.input(|i| i.max_texture_side))
                    .map(|image| ctx.load_texture("preview", image, egui::TextureOptions::LINEAR));
            }
            Err(e) => self.notes = vec![format!("No preview: {e}")],
        }
    }
}

/// The bitmap as a picture no taller than a texture may be. `None` if it has
/// no rows.
fn image(bitmap: &Bitmap, max_side: usize) -> Option<egui::ColorImage> {
    let (width, height) = (bitmap.width(), bitmap.height().min(max_side));
    if width == 0 || height == 0 {
        return None;
    }
    let mut grey = Vec::with_capacity(width * height);
    for y in 0..height {
        grey.extend((0..width).map(|x| if bitmap.is_black(x, y) { 0 } else { 255 }));
    }
    Some(egui::ColorImage::from_gray([width, height], &grey))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::draw;

    #[test]
    fn the_picture_follows_the_data() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        let mut show = |data: &[u8]| {
            draw(&ctx, egui::vec2(400.0, 800.0), Vec::new(), |ui| {
                preview.show(ui, data, 576);
                Vec::new()
            });
            (preview.picture.as_ref().map(egui::TextureHandle::resolution), preview.notes.len())
        };
        let (size, notes) = show(b"Hello\n");
        assert_eq!(size.unwrap()[0], 576);
        assert_eq!(notes, 0);
        assert_eq!(show(b"").0, None);
        let (_, notes) = show(b"\x1D(A\x02\x00\x00\x02");
        assert!(notes > 0);
    }
}
