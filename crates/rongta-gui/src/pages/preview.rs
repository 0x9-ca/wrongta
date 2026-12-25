//! The layout preview: a picture of what a byte stream prints.
//!
//! [`Preview::show`] may be called in every frame with whatever the page would
//! send now. It draws only when the data has changed. Short data is drawn at
//! once; long data, for example a file with pictures, on a thread of its own
//! while the last picture stays visible. At most one such thread runs, and
//! when it is done the newest data is next.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use eframe::egui;
use egui::emath::GuiRounding;
use egui::{pos2, vec2, Color32, Rect};
use rongta_escpos::render::{render, Options, Page, RenderError};
use rongta_escpos::Bitmap;

use super::Worker;

/// Dots per millimetre at 203 dpi.
const DOTS_PER_MM: usize = 8;
/// Data up to this size is drawn at once, unless it prints more than
/// [`INLINE_ROWS`]. Both together keep that within a few milliseconds.
const INLINE_BYTES: usize = 4096;
const INLINE_ROWS: usize = 4000;
/// Rows of one texture. Only the textures in view exist, so that a receipt
/// of several metres needs no more graphics memory than a short one.
const TILE_ROWS: usize = 512;
/// White paper around the printable dots, in points.
const MARGIN: f32 = 6.0;
/// Notes shown without opening the list.
const NOTES_SHOWN: usize = 4;
/// Colour of the cut marks on the white paper.
const CUT_MARK: Color32 = Color32::from_rgb(170, 30, 30);

/// Draws a byte stream and keeps the picture until the stream changes.
#[derive(Default)]
pub(crate) struct Preview {
    /// The newest stream and paper width.
    wanted: Option<Stream>,
    /// `wanted` is neither drawn nor being drawn.
    waiting: bool,
    drawing: Worker<Drawn>,
    drawn: Option<Drawn>,
    /// The visible parts of the picture, by their number from the top.
    tiles: BTreeMap<usize, egui::TextureHandle>,
    /// One dot per point instead of the whole width.
    full_size: bool,
}

#[derive(Clone)]
struct Stream {
    data: Arc<[u8]>,
    width_dots: u16,
}

/// A finished picture.
struct Drawn {
    page: Option<Page>,
    /// Why the picture is missing or not complete.
    problem: Option<String>,
}

impl Preview {
    /// Show `data` on paper with `width_dots` printable dots.
    ///
    /// The picture is scaled down to the available width and takes most of
    /// the visible height at the most; longer receipts scroll inside it.
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, data: &[u8], width_dots: u16) {
        self.update(ui.ctx(), data, width_dots);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Layout preview. The printer's own letters look different.")
                    .small(),
            );
            if self.is_drawing() {
                ui.spinner();
            }
        });
        let Some(drawn) = &self.drawn else {
            ui.label("Drawing the preview...");
            return;
        };
        if let Some(problem) = &drawn.problem {
            ui.label(problem);
        }
        let Some(page) = &drawn.page else { return };
        notes_ui(ui, page);
        if page.bitmap().height() == 0 {
            ui.label("Nothing would be printed.");
            return;
        }
        let paper = page.bitmap().width() as f32;
        let fit = ((ui.available_width() - 2.0 * MARGIN) / paper).clamp(0.05, 1.0);
        ui.horizontal_wrapped(|ui| {
            let cuts = match page.cuts().len() {
                0 => String::new(),
                1 => ", 1 cut".into(),
                n => format!(", {n} cuts"),
            };
            ui.label(format!(
                "Paper: about {} mm{cuts}",
                page.paper_dots().div_ceil(DOTS_PER_MM)
            ));
            if fit < 1.0 {
                ui.selectable_value(&mut self.full_size, false, "Whole width");
                ui.selectable_value(&mut self.full_size, true, "Full size");
            }
        });
        let scale = if self.full_size { 1.0 } else { fit };
        let height = (ui.clip_rect().height() * 0.7).max(160.0);
        paper_ui(ui, page, scale, height, &mut self.tiles);
    }

    /// The newest data is not in the picture yet.
    fn is_drawing(&self) -> bool {
        self.waiting || self.drawing.is_running()
    }

    /// Take in new data and finished pictures.
    fn update(&mut self, ctx: &egui::Context, data: &[u8], width_dots: u16) {
        if let Some(result) = self.drawing.poll() {
            // Perhaps not the newest data any more, but newer than what is
            // shown. Large data that keeps changing would otherwise never be
            // seen.
            self.set(result.unwrap_or_else(|e| Drawn::failed(format!("No preview: {e}."))));
        }
        let known = |s: &Stream| s.width_dots == width_dots && *s.data == *data;
        if !self.wanted.as_ref().is_some_and(known) {
            self.wanted = Some(Stream {
                data: data.into(),
                width_dots,
            });
            self.waiting = true;
        }
        let Some(stream) = self.wanted.as_ref().filter(|_| self.waiting) else {
            return;
        };
        if let Some(drawn) = Drawn::at_once(stream) {
            // Forgets a thread that still draws older data.
            self.drawing = Worker::default();
            self.waiting = false;
            self.set(drawn);
        } else if !self.drawing.is_running() {
            let stream = stream.clone();
            self.waiting = false;
            self.drawing
                .start(ctx, false, move || Ok(Drawn::new(&stream)));
        }
    }

    fn set(&mut self, drawn: Drawn) {
        self.tiles.clear();
        self.drawn = Some(drawn);
    }
}

impl Drawn {
    fn failed(problem: String) -> Self {
        Drawn {
            page: None,
            problem: Some(problem),
        }
    }

    /// The picture of short data, `None` if it takes longer to draw.
    fn at_once(stream: &Stream) -> Option<Self> {
        if stream.data.len() > INLINE_BYTES {
            return None;
        }
        let options = stream.options(INLINE_ROWS);
        match render(&stream.data, &options) {
            Ok(page) => Some(Drawn {
                page: Some(page),
                problem: None,
            }),
            Err(RenderError::TooLong { .. }) => None,
            Err(e) => Some(Drawn::failed(format!("No preview: {e}."))),
        }
    }

    fn new(stream: &Stream) -> Self {
        let options = stream.options(Options::default().max_rows);
        let mut data = &*stream.data;
        let mut problem = None;
        loop {
            match render(data, &options) {
                Ok(page) => {
                    return Drawn {
                        page: Some(page),
                        problem,
                    }
                }
                // Show what comes before the command that is too much. The
                // start of a stream ends sooner than the stream, so this
                // comes to an end.
                Err(RenderError::TooLong { offset, max_rows }) if offset < data.len() => {
                    data = &data[..offset];
                    problem = Some(format!(
                        "This is a very long printout. The preview shows only the first {} m.",
                        max_rows / DOTS_PER_MM / 1000
                    ));
                }
                Err(e) => return Drawn::failed(format!("No preview: {e}.")),
            }
        }
    }
}

impl Stream {
    fn options(&self, max_rows: usize) -> Options {
        Options {
            width_dots: self.width_dots,
            max_rows,
            ..Options::default()
        }
    }
}

/// What the picture does not show, most of it worth knowing before printing.
fn notes_ui(ui: &mut egui::Ui, page: &Page) {
    let show = |ui: &mut egui::Ui, note: &rongta_escpos::render::Note| {
        let mut text = format!("Note: {}", note.text);
        if note.count > 1 {
            text.push_str(&format!(" ({} times)", note.count));
        }
        ui.label(text)
            .on_hover_text(format!("At byte {} of the data", note.offset));
    };
    let (first, rest) = page.notes().split_at(page.notes().len().min(NOTES_SHOWN));
    for note in first {
        show(ui, note);
    }
    if !rest.is_empty() {
        egui::CollapsingHeader::new(format!("{} more notes", rest.len()))
            .id_salt("notes")
            .show(ui, |ui| rest.iter().for_each(|note| show(ui, note)));
    }
}

/// The paper itself, `scale` points per dot.
fn paper_ui(
    ui: &mut egui::Ui,
    page: &Page,
    scale: f32,
    max_height: f32,
    tiles: &mut BTreeMap<usize, egui::TextureHandle>,
) {
    let bitmap = page.bitmap();
    let size = vec2(bitmap.width() as f32, bitmap.height() as f32) * scale;
    egui::ScrollArea::both()
        .id_salt("preview")
        .max_height(max_height)
        .show_viewport(ui, |ui, viewport| {
            let (rect, response) = ui
                .allocate_exact_size(size + egui::Vec2::splat(2.0 * MARGIN), egui::Sense::hover());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Image, true, "Preview of the printout")
            });
            let painter = ui.painter();
            painter.rect_filled(rect, 0.0, Color32::WHITE);
            let origin =
                (rect.min + egui::Vec2::splat(MARGIN)).round_to_pixels(ui.ctx().pixels_per_point());
            let row = |y: usize| origin.y + y as f32 * scale;

            let visible = visible_tiles(viewport.y_range(), scale, bitmap.height());
            tiles.retain(|n, _| visible.contains(n));
            for n in visible {
                let rows = n * TILE_ROWS..((n + 1) * TILE_ROWS).min(bitmap.height());
                let tile = tiles.entry(n).or_insert_with(|| {
                    let image = image(bitmap, rows.clone());
                    ui.ctx()
                        .load_texture("preview", image, egui::TextureOptions::LINEAR)
                });
                let place = Rect::from_min_max(
                    pos2(origin.x, row(rows.start)),
                    pos2(origin.x + size.x, row(rows.end)),
                );
                let whole = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                painter.image(tile.id(), place, whole, Color32::WHITE);
            }

            // The drawn cut line is a single dot high, too thin to be seen in
            // a picture that is scaled down.
            let area = ui.clip_rect();
            for y in page
                .cuts()
                .iter()
                .map(|y| row(*y + 1))
                .filter(|y| area.y_range().contains(*y))
            {
                let line = [pos2(rect.min.x, y), pos2(rect.max.x, y)];
                painter.extend(egui::Shape::dashed_line(&line, (2.0, CUT_MARK), 8.0, 5.0));
                painter.text(
                    pos2(rect.max.x.min(area.max.x) - 4.0, y - 2.0),
                    egui::Align2::RIGHT_BOTTOM,
                    "cut",
                    egui::TextStyle::Small.resolve(ui.style()),
                    CUT_MARK,
                );
            }
        });
}

/// The tiles in the part of the picture that is scrolled into view, given in
/// points from the top of the paper.
fn visible_tiles(view: egui::Rangef, scale: f32, rows: usize) -> Range<usize> {
    let tile = TILE_ROWS as f32 * scale;
    let last = rows.div_ceil(TILE_ROWS);
    // Casts from f32 stop at 0 and at the largest number.
    let first = (((view.min - MARGIN) / tile).floor() as usize).min(last);
    let end = (((view.max - MARGIN) / tile).ceil() as usize).clamp(first, last);
    first..end
}

/// Some rows of the bitmap as a picture.
fn image(bitmap: &Bitmap, rows: Range<usize>) -> egui::ColorImage {
    let width = bitmap.width();
    let mut grey = Vec::with_capacity(width * rows.len());
    for y in rows.clone() {
        grey.extend((0..width).map(|x| if bitmap.is_black(x, y) { 0 } else { 255 }));
    }
    egui::ColorImage::from_gray([width, rows.len()], &grey)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing;

    /// Draw `data` until the picture is up to date.
    fn show(ctx: &egui::Context, preview: &mut Preview, data: &[u8]) {
        loop {
            frame(ctx, preview, data);
            if !preview.is_drawing() {
                return;
            }
            std::thread::yield_now();
        }
    }

    fn frame(ctx: &egui::Context, preview: &mut Preview, data: &[u8]) {
        testing::show(ctx, vec2(400.0, 800.0), Vec::new(), |ui| {
            preview.show(ui, data, 576);
            Vec::new()
        });
    }

    fn page(preview: &Preview) -> &Page {
        preview.drawn.as_ref().unwrap().page.as_ref().unwrap()
    }

    /// The text of the last frame.
    fn texts(ctx: &egui::Context, preview: &mut Preview, data: &[u8]) -> String {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 800.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| preview.show(ui, data, 576));
        output.textures_delta.clear();
        let texts = output.shapes.iter().filter_map(|s| match &s.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn the_picture_follows_the_data() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        // Short data is there in the first frame.
        frame(&ctx, &mut preview, b"Hello\n");
        assert!(!preview.is_drawing());
        assert_eq!(page(&preview).text(), "Hello\n");
        assert_eq!(preview.tiles.len(), 1);
        assert_eq!(preview.tiles[&0].resolution(), [576, 30]);
        frame(&ctx, &mut preview, b"");
        assert_eq!(page(&preview).bitmap().height(), 0);
        assert!(texts(&ctx, &mut preview, b"").contains("Nothing would be printed."));
    }

    #[test]
    fn notes_and_cuts_are_named() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        let data = b"A\n\x1BB\x01\x01\x1DV\x00B\n\x1DV\x01";
        let shown = texts(&ctx, &mut preview, data);
        assert!(shown.contains("Note: beeps"), "{shown}");
        assert!(shown.contains("2 cuts"), "{shown}");
        assert_eq!(shown.lines().filter(|l| *l == "cut").count(), 2, "{shown}");
        // More notes than fit are counted, and the count can be opened.
        let many: Vec<u8> = (1..=9)
            .flat_map(|n| [0x1B, b'R', n])
            .chain(*b"A\n")
            .collect();
        let shown = texts(&ctx, &mut preview, &many);
        assert_eq!(
            shown.lines().filter(|l| l.starts_with("Note: ")).count(),
            NOTES_SHOWN
        );
        assert!(shown.contains("5 more notes"), "{shown}");
    }

    /// Long data does not hold up the window: the old picture stays until the
    /// new one is there, and what was typed meanwhile comes last.
    #[test]
    fn long_data_is_drawn_in_the_background_and_the_newest_wins() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        frame(&ctx, &mut preview, b"old\n");
        let long = |last: &str| format!("{}{last}\n", "A line of text\n".repeat(400)).into_bytes();
        // Hold the thread's place, so that the test does not depend on speed.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        preview.drawing.start(&ctx, false, move || {
            let _ = wait.recv();
            Ok(Drawn::failed("in between".into()))
        });
        frame(&ctx, &mut preview, &long("one"));
        frame(&ctx, &mut preview, &long("two"));
        assert_eq!(page(&preview).text(), "old\n");
        assert!(preview.is_drawing() && preview.waiting);
        go.send(()).unwrap();
        show(&ctx, &mut preview, &long("two"));
        assert!(page(&preview).text().ends_with("two\n"));

        // Short data does not wait for a thread, and that thread's picture is
        // not shown any more.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        preview.drawing.start(&ctx, false, move || {
            let _ = wait.recv();
            Ok(Drawn::failed("too late".into()))
        });
        frame(&ctx, &mut preview, b"short\n");
        assert!(!preview.is_drawing());
        let _ = go.send(());
        frame(&ctx, &mut preview, b"short\n");
        assert_eq!(page(&preview).text(), "short\n");
    }

    /// Only the visible part of a long receipt is a texture.
    #[test]
    fn a_long_receipt_uses_few_textures() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        // 100 bytes that feed 8500 rows are not drawn at once either.
        let feeds = b"\x1BJ\xFF".repeat(34);
        frame(&ctx, &mut preview, &feeds);
        assert!(preview.drawn.is_none());
        show(&ctx, &mut preview, &feeds);
        assert_eq!(page(&preview).bitmap().height(), 34 * 255);
        frame(&ctx, &mut preview, &feeds);
        assert!(
            (1..=3).contains(&preview.tiles.len()),
            "{:?}",
            preview.tiles.keys()
        );

        assert_eq!(
            visible_tiles(egui::Rangef::new(0.0, 500.0), 0.5, 8670),
            0..2
        );
        assert_eq!(
            visible_tiles(egui::Rangef::new(4000.0, 4500.0), 0.5, 8670),
            15..17
        );
        assert_eq!(visible_tiles(egui::Rangef::new(0.0, 500.0), 0.5, 30), 0..1);
        assert_eq!(
            visible_tiles(egui::Rangef::new(9000.0, 9500.0), 0.5, 30),
            1..1
        );
    }

    #[test]
    fn a_printout_of_many_metres_shows_its_start() {
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        show(&ctx, &mut preview, &b"\x1BJ\xFF".repeat(200));
        assert!(page(&preview).bitmap().height() > 23_000);
        let problem = preview.drawn.as_ref().unwrap().problem.as_deref().unwrap();
        assert!(problem.contains("first 3 m"), "{problem}");
        // A paper width that cannot be drawn is no reason to stop.
        testing::show(&ctx, vec2(400.0, 800.0), Vec::new(), |ui| {
            preview.show(ui, b"A\n", 0);
            Vec::new()
        });
        let problem = preview.drawn.as_ref().unwrap().problem.as_deref().unwrap();
        assert!(problem.starts_with("No preview"), "{problem}");
    }

    #[test]
    fn black_dots_stay_black() {
        let bitmap = Bitmap::new(8, vec![0x80, 0x01, 0xFF]).unwrap();
        let picture = image(&bitmap, 1..3);
        assert_eq!(picture.resolution(), [8, 2]);
        let black: Vec<bool> = picture
            .pixels()
            .iter()
            .map(|p| *p == Color32::BLACK)
            .collect();
        assert_eq!(
            black[..8],
            [false, false, false, false, false, false, false, true]
        );
        assert_eq!(black[8..], [true; 8]);
    }
}
