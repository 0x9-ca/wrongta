//! Print a picture: a logo, a drawing or a photo.
//!
//! The file is decoded once, on a worker, and kept. Every change of a choice
//! converts it again, one conversion at a time, and the preview shows exactly
//! the bytes that the Print button sends.

use std::path::Path;
use std::sync::Arc;

use eframe::egui;
use egui::RichText;
use rongta_escpos::{Align, CutMode, EscPos};
use rongta_image::logo::{self, SUPPORTED_FORMATS};
use rongta_image::{Dither, DynamicImage, Fit, ImageOptions, RasterWarning, Rotation};

use super::preview::Preview;
use super::{
    check_print, choice, dpi, dropped_files, labelled, main_button, paper_remark, send_button,
    split, typed_path, PageAction, PageEnv, Worker,
};

/// The size of the picture on paper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Size {
    /// One pixel is one dot, unless that is wider than the paper.
    Original,
    PaperWidth,
    /// Percent of the paper width.
    Part(u32),
}

impl Size {
    fn label(self) -> &'static str {
        match self {
            Size::Original => "Original, or fit to paper",
            Size::PaperWidth => "As wide as the paper",
            Size::Part(_) => "Part of the paper width",
        }
    }
}

const ROTATIONS: [(Rotation, &str); 4] = [
    (Rotation::None, "Not turned"),
    (Rotation::Quarter, "Quarter turn right"),
    (Rotation::Half, "Upside down"),
    (Rotation::ThreeQuarters, "Quarter turn left"),
];

const PLACES: [(Align, &str); 3] = [
    (Align::Left, "Left"),
    (Align::Center, "Center"),
    (Align::Right, "Right"),
];

/// How grey is printed. The first one uses the threshold.
const DITHERS: [(Dither, &str); 4] = [
    (Dither::Threshold(128), "Off, for logos and text"),
    (Dither::FloydSteinberg, "Photo, even shades"),
    (Dither::Atkinson, "Photo, more contrast"),
    (Dither::Ordered, "Regular pattern"),
];

/// Everything the user can set. The defaults print a picture as version
/// 0.4.0 did.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Choices {
    size: Size,
    rotate: Rotation,
    place: Align,
    dither: Dither,
    brightness: i32,
    contrast: i32,
    invert: bool,
    trim: bool,
    cut: bool,
}

impl Default for Choices {
    fn default() -> Self {
        Choices {
            size: Size::Original,
            rotate: Rotation::None,
            place: Align::Center,
            dither: Dither::default(),
            brightness: 0,
            contrast: 0,
            invert: false,
            trim: false,
            cut: false,
        }
    }
}

impl Choices {
    fn options(&self, width_dots: u16) -> ImageOptions {
        let paper = u32::from(width_dots);
        ImageOptions {
            rotate: self.rotate,
            dither: self.dither,
            brightness: self.brightness,
            contrast: self.contrast,
            invert: self.invert,
            trim: self.trim,
            fit: match self.size {
                Size::Original => Fit::Shrink,
                Size::PaperWidth => Fit::Fill,
                Size::Part(percent) => Fit::Width((paper * percent / 100).max(1)),
            },
            ..ImageOptions::for_dots(paper)
        }
    }
}

/// A decoded picture.
struct Picture {
    /// Its file name.
    name: String,
    image: Arc<DynamicImage>,
}

/// What a conversion depends on. The first number tells pictures apart.
type Inputs = (u64, Choices, u16);

/// A picture ready to print.
struct Ready {
    data: Vec<u8>,
    width: u32,
    height: u32,
    warning: Option<RasterWarning>,
    /// See [`check_print`].
    remark: Option<String>,
}

/// The page "Picture".
#[derive(Default)]
pub(crate) struct ImagePage {
    /// The path field.
    path: String,
    loader: Worker<Picture>,
    /// Name of the file being read.
    loading: String,
    /// The current picture and its number.
    picture: Option<Picture>,
    number: u64,
    error: Option<String>,
    choices: Choices,
    converter: Worker<Ready>,
    /// What the converter is working on.
    converting: Option<Inputs>,
    converted: Option<(Inputs, Result<Ready, String>)>,
    preview: Preview,
}

impl ImagePage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        let mut actions = Vec::new();
        self.follow_workers(ui.ctx(), env);
        let dropped = dropped_files(ui);
        if let Some(file) = dropped.first() {
            self.path = file.display().to_string();
            self.open(ui.ctx(), env, file);
            if dropped.len() > 1 {
                actions.push(PageAction::Toast {
                    message: "Only the first of the dropped files is used.".into(),
                    ok: false,
                });
            }
        }
        split(
            ui,
            "picture",
            self,
            |ui, page| {
                ui.heading("Print a picture");
                page.file_ui(ui, env);
                if page.picture.is_some() {
                    ui.add_space(8.0);
                    page.choices_ui(ui);
                    ui.add_space(8.0);
                    actions.extend(page.print_ui(ui, env));
                }
            },
            |ui, page| match (&page.picture, &page.converted) {
                (None, _) => {
                    ui.label("Open a picture to see how it prints.");
                }
                (Some(_), Some((_, Ok(ready)))) => {
                    page.preview.show(ui, &ready.data, env.width_dots);
                }
                _ => {}
            },
        );
        actions
    }

    /// Take finished work and start the next conversion.
    fn follow_workers(&mut self, ctx: &egui::Context, env: &PageEnv<'_>) {
        match self.loader.poll() {
            Some(Ok(picture)) => {
                self.picture = Some(picture);
                self.number += 1;
                self.converted = None;
            }
            Some(Err(e)) => self.error = Some(e),
            None => {}
        }
        if let Some(result) = self.converter.poll() {
            self.converted = self.converting.take().map(|inputs| (inputs, result));
        }
        // One conversion at a time: a slider changes faster than a large
        // photo is converted. The newest choices follow when it is done.
        let inputs = (self.number, self.choices, env.width_dots);
        let current = self
            .converted
            .as_ref()
            .is_some_and(|(done, _)| *done == inputs);
        let Some(picture) = &self.picture else { return };
        if current || self.converter.is_running() {
            return;
        }
        let image = picture.image.clone();
        let (_, choices, width) = inputs;
        self.converting = Some(inputs);
        self.converter.start(ctx, env.synchronous, move || {
            convert(&image, &choices, width)
        });
    }

    fn open(&mut self, ctx: &egui::Context, env: &PageEnv<'_>, path: &Path) {
        self.error = None;
        // The last part of the path, or all of it for a folder like "..".
        let name = path.file_name().unwrap_or(path.as_os_str());
        self.loading = name.to_string_lossy().into_owned();
        let name = self.loading.clone();
        let Some(path) = path.to_str().map(str::to_string) else {
            self.error =
                Some("The path has characters that cannot be read. Rename the file.".into());
            return;
        };
        self.loader.start(ctx, env.synchronous, move || {
            let image = Arc::new(logo::load(&path)?);
            Ok(Picture { name, image })
        });
    }

    /// The path field and what is open.
    fn file_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) {
        ui.horizontal_wrapped(|ui| {
            let field = labelled(ui, "Picture file", |ui| {
                let width = ui.available_width().min(320.0);
                ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(width))
            });
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let path = typed_path(&self.path).to_string();
            let open = ui.add_enabled(!path.is_empty(), egui::Button::new("Open"));
            if open.clicked() || enter && !path.is_empty() {
                self.open(ui.ctx(), env, Path::new(&path));
            }
        });
        ui.label(
            RichText::new(format!(
                "Enter the path of a {SUPPORTED_FORMATS} file, or drop the file on this window."
            ))
            .weak(),
        );
        if self.loader.is_running() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(format!("Reading {}", self.loading));
            });
        }
        if let Some(error) = &self.error {
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
        }
        if let Some(remark) = paper_remark(env) {
            ui.label(RichText::new(remark).color(ui.visuals().warn_fg_color));
        }
        let mut remove = false;
        if let Some(Picture { name, image }) = &self.picture {
            ui.horizontal_wrapped(|ui| {
                let (width, height) = (image.width(), image.height());
                ui.strong(name);
                ui.label(format!("{width} x {height} pixels"));
                remove = ui.button("Close picture").clicked();
            });
        }
        if remove {
            self.picture = None;
            self.converted = None;
        }
    }

    fn choices_ui(&mut self, ui: &mut egui::Ui) {
        let choices = &mut self.choices;
        let part = match choices.size {
            Size::Part(percent) => percent,
            _ => 50,
        };
        let sizes = [Size::Original, Size::PaperWidth, Size::Part(part)];
        let mut dithers = DITHERS;
        if let Dither::Threshold(_) = choices.dither {
            dithers[0].0 = choices.dither;
        }
        ui.horizontal_wrapped(|ui| {
            choice(
                ui,
                "Size",
                &mut choices.size,
                &sizes.map(|size| (size, size.label())),
            );
            if let Size::Part(percent) = &mut choices.size {
                labelled(ui, "Width", |ui| {
                    ui.add(egui::Slider::new(percent, 5..=100).suffix(" %"))
                });
            }
            choice(ui, "Turn", &mut choices.rotate, &ROTATIONS);
            choice(ui, "Position", &mut choices.place, &PLACES);
        });
        ui.horizontal_wrapped(|ui| {
            choice(ui, "Dithering", &mut choices.dither, &dithers).on_hover_text(
                "Shows the greys of a photo as patterns of dots. Without it, every dot is black or \
                 white by the threshold alone, which keeps the edges of a logo sharp.",
            );
            if let Dither::Threshold(level) = &mut choices.dither {
                labelled(ui, "Threshold", |ui| {
                    ui.add(egui::Slider::new(level, 1..=255))
                })
                .on_hover_text(
                    "How light a grey may be to print black. A higher threshold prints more.",
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (name, value) in [
                ("Brightness", &mut choices.brightness),
                ("Contrast", &mut choices.contrast),
            ] {
                labelled(ui, name, |ui| ui.add(egui::Slider::new(value, -100..=100)));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut choices.invert, "Invert")
                .on_hover_text("Swap black and white, for a white logo on a dark background.");
            ui.checkbox(&mut choices.trim, "Remove white margins")
                .on_hover_text("Cut away the empty edges of the picture before it is scaled.");
            ui.checkbox(&mut choices.cut, "Cut the paper afterwards");
            let changed = *choices != Choices::default();
            if ui
                .add_enabled(changed, egui::Button::new("Reset choices"))
                .clicked()
            {
                *choices = Choices::default();
            }
        });
    }

    /// The result of the choices and the Print button.
    fn print_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Option<PageAction> {
        let inputs = (self.number, self.choices, env.width_dots);
        let mut data = None;
        match &self.converted {
            Some((_, Err(e))) => {
                let text = format!("This picture cannot be printed: {e}.");
                ui.label(RichText::new(text).color(ui.visuals().error_fg_color));
            }
            Some((done, Ok(ready))) => {
                let mm = |dots: u32| (f64::from(dots) * 25.4 / f64::from(dpi(env.printer))).round();
                ui.label(format!(
                    "On paper: {} x {} dots, about {} x {} mm. The paper has room for {} dots.",
                    ready.width,
                    ready.height,
                    mm(ready.width),
                    mm(ready.height),
                    env.width_dots
                ));
                if let Some(warning) = &ready.warning {
                    let text = warning.to_string();
                    ui.label(RichText::new(text).color(ui.visuals().warn_fg_color));
                }
                if let Some(remark) = &ready.remark {
                    ui.label(RichText::new(remark).weak());
                }
                // Nothing would show on the paper, which looks like a fault
                // of the printer.
                let blank = ready.warning == Some(RasterWarning::Blank);
                if *done == inputs && !blank {
                    data = Some(&ready.data);
                }
            }
            None => {}
        }
        let problem = data
            .is_none()
            .then_some("The picture is not ready to print.");
        let mut clicked = false;
        ui.horizontal_wrapped(|ui| {
            clicked = send_button(ui, env, main_button(ui, "Print picture"), problem);
            if self.converter.is_running() {
                ui.spinner();
            }
        });
        let data = data.filter(|_| clicked)?.clone();
        Some(PageAction::Send {
            label: "Print picture".into(),
            data,
            private: false,
        })
    }
}

/// The dots and the bytes for the printer.
fn convert(image: &DynamicImage, choices: &Choices, width_dots: u16) -> Result<Ready, String> {
    let raster = logo::convert(image, &choices.options(width_dots))?;
    let mut data = raster.to_escpos(choices.place, width_dots.into())?;
    if choices.cut {
        // The picture already ends with three blank lines.
        let mut cut = EscPos::new();
        cut.cut(CutMode::Partial);
        data.extend_from_slice(cut.as_bytes());
    }
    Ok(Ready {
        remark: check_print(&data)?,
        data,
        width: raster.width(),
        height: raster.height(),
        warning: raster.warning(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{
        assert_nothing_is_cut_off, dropped, printer, sent, Fixture, TestDir, User,
    };
    use image::{GrayImage, Luma};
    use rongta_escpos::decode::{decode, Kind};
    use rongta_settings::SettingValue;
    use std::path::PathBuf;

    /// Somebody at the page, with a printer and a folder for pictures.
    struct Desk {
        page: ImagePage,
        user: User,
        fixture: Fixture,
        dir: TestDir,
    }

    impl Desk {
        fn new(tag: &str) -> Self {
            let fixture = Fixture {
                printer: printer("80Series2"),
                ..Default::default()
            };
            Desk {
                page: ImagePage::default(),
                user: User::new(1100.0, 1400.0),
                fixture,
                dir: TestDir::new(tag),
            }
        }

        /// A picture file whose dot at x, y is as dark as `shade` says.
        fn file(&self, name: &str, size: (u32, u32), shade: impl Fn(u32, u32) -> u8) -> PathBuf {
            let path = self.dir.path().join(name);
            let img = GrayImage::from_fn(size.0, size.1, |x, y| Luma([shade(x, y)]));
            img.save(&path).unwrap();
            path
        }

        fn drop_files(&mut self, paths: &[&Path]) -> Vec<PageAction> {
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user
                .frame(dropped(paths), &mut |ui| page.show(ui, &env))
                .0
        }

        fn click(&mut self, name: &str) -> Vec<PageAction> {
            let env = self.fixture.env();
            let page = &mut self.page;
            // The first frames take in the picture and then its dots.
            for _ in 0..2 {
                self.user.look(&mut |ui| page.show(ui, &env));
            }
            self.user.click(name, &mut |ui| page.show(ui, &env))
        }

        fn choose(&mut self, name: &str, option: &str) {
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user
                .choose(name, option, &mut |ui| page.show(ui, &env));
        }

        /// Everything on the page once the picture is converted.
        fn text(&mut self) -> String {
            let env = self.fixture.env();
            let page = &mut self.page;
            for _ in 0..2 {
                self.user.look(&mut |ui| page.show(ui, &env));
            }
            let widgets = self.user.look(&mut |ui| page.show(ui, &env));
            widgets.into_iter().map(|w| w.name + "\n").collect()
        }

        fn can_print(&mut self) -> bool {
            self.text();
            let env = self.fixture.env();
            let page = &mut self.page;
            self.user
                .find("Print picture", &mut |ui| page.show(ui, &env))
                .is_some_and(|button| button.enabled)
        }

        fn print(&mut self) -> Vec<u8> {
            let actions = self.click("Print picture");
            let (label, data, private) = sent(&actions);
            assert_eq!((label, private), ("Print picture", false));
            data.to_vec()
        }
    }

    /// Width in bytes, rows and dots of the pictures in `data`.
    fn rasters(data: &[u8]) -> Vec<(u16, u16, Vec<u8>)> {
        decode(data)
            .filter_map(|command| match command.kind {
                Kind::Raster {
                    width_bytes,
                    rows,
                    data,
                    ..
                } => Some((width_bytes, rows, data.to_vec())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn without_any_choice_a_picture_prints_as_in_0_4_0() {
        let mut desk = Desk::new("same");
        // Wider than the paper, so that it is scaled as well.
        let path = desk.file("logo.png", (700, 90), |x, y| ((x * 7 + y * 13) % 256) as u8);
        assert!(desk.drop_files(&[&path]).is_empty());
        let expected = logo::escpos_from_file(path.to_str().unwrap(), 80).unwrap();
        assert_eq!(desk.print(), expected);
        let text = desk.text();
        assert!(text.contains("700 x 90 pixels"), "{text}");
        assert!(text.contains("576 x 74 dots, about 72 x 9 mm"), "{text}");
    }

    #[test]
    fn a_pasted_path_opens_and_a_wrong_one_explains_itself() {
        let mut desk = Desk::new("paste");
        let path = desk.file("my logo.png", (16, 8), |x, _| if x < 8 { 0 } else { 255 });
        let fill = |desk: &mut Desk, text: &str| {
            let env = desk.fixture.env();
            let page = &mut desk.page;
            desk.user
                .fill("Picture file", text, &mut |ui| page.show(ui, &env));
        };
        fill(&mut desk, &format!(" \"{}\" ", path.display()));
        desk.click("Open");
        assert_eq!(rasters(&desk.print()), [(2, 8, [0xFF, 0].repeat(8))]);
        // A wrong path says so and keeps the picture.
        let missing = desk.dir.path().join("none.png");
        fill(&mut desk, &missing.display().to_string());
        desk.click("Open");
        let text = desk.text();
        assert!(
            text.contains(&format!("cannot open {}", missing.display())),
            "{text}"
        );
        assert_eq!(rasters(&desk.print()).len(), 1);
        desk.click("Close picture");
        assert!(!desk.text().contains("Print picture"));
    }

    #[test]
    fn only_one_of_several_dropped_files_is_used() {
        let mut desk = Desk::new("drop");
        let first = desk.file("first.png", (8, 8), |_, _| 0);
        let second = desk.file("second.png", (8, 8), |_, _| 0);
        let actions = desk.drop_files(&[&first, &second]);
        assert!(matches!(
            actions.as_slice(),
            [PageAction::Toast { ok: false, .. }]
        ));
        let text = desk.text();
        assert!(
            text.contains("first.png") && !text.contains("second.png"),
            "{text}"
        );
    }

    #[test]
    fn the_file_is_read_once_and_the_choices_change_the_dots() {
        let mut desk = Desk::new("choices");
        let path = desk.file("grey.png", (64, 16), |x, _| if x < 32 { 0 } else { 150 });
        desk.drop_files(&[&path]);
        desk.text();
        std::fs::remove_file(&path).unwrap();
        let black = |data: &[u8]| -> u32 {
            rasters(data)
                .iter()
                .flat_map(|(_, _, dots)| dots)
                .map(|b| b.count_ones())
                .sum()
        };
        assert_eq!(black(&desk.print()), 32 * 16);
        // The dark half turns white, and 255 - 150 is below the threshold.
        desk.click("Invert");
        assert_eq!(
            rasters(&desk.print())[0].2[..8],
            [0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]
        );
        desk.click("Reset choices");
        // Dithering shows the grey half as a mix of dots.
        desk.choose("Dithering", "Photo, even shades");
        let dithered = black(&desk.print());
        assert!(
            (32 * 16 + 100..64 * 16 - 100).contains(&dithered),
            "{dithered}"
        );
        desk.choose("Size", "As wide as the paper");
        assert_eq!(rasters(&desk.print())[0].0, 72);
        desk.choose("Turn", "Quarter turn right");
        // 16 x 64 on 576 dots: more rows than one picture command takes.
        let bands = rasters(&desk.print());
        assert!(bands.len() > 1 && bands.iter().all(|(width, ..)| *width == 72));
        assert_eq!(
            bands
                .iter()
                .map(|(_, rows, _)| u32::from(*rows))
                .sum::<u32>(),
            2304
        );
    }

    #[test]
    fn position_and_cut_follow_the_choices() {
        let mut desk = Desk::new("place");
        let path = desk.file("dot.png", (8, 8), |_, _| 0);
        desk.drop_files(&[&path]);
        let plain = desk.print();
        assert!(!decode(&plain).any(|command| matches!(command.kind, Kind::Cut { .. })));
        desk.choose("Position", "Right");
        desk.click("Cut the paper afterwards");
        let data = desk.print();
        assert!(decode(&data).any(|command| command.kind == Kind::Align(2)));
        let last = decode(&data).last().unwrap();
        assert_eq!(
            last.kind,
            Kind::Cut {
                full: false,
                feed: None
            }
        );
        desk.click("Reset choices");
        assert_eq!(desk.print(), plain);
    }

    #[test]
    fn a_blank_picture_is_not_printed_and_a_black_one_gets_a_warning() {
        let mut desk = Desk::new("blank");
        let blank = desk.file("white.png", (32, 32), |_, _| 255);
        desk.drop_files(&[&blank]);
        assert!(desk.text().contains("the paper would stay blank"));
        assert!(!desk.can_print());
        desk.click("Invert");
        assert!(desk.text().contains("almost completely black"));
        assert_eq!(rasters(&desk.print())[0].2, vec![0xFF; 4 * 32]);
    }

    #[test]
    fn the_paper_and_the_model_decide_the_width() {
        let mut desk = Desk::new("width");
        desk.fixture.printer = printer("RP807");
        desk.fixture.width_dots = 512;
        let path = desk.file("wide.png", (1000, 20), |_, _| 0);
        desk.drop_files(&[&path]);
        let data = desk.print();
        assert!(decode(&data).any(|command| command.kind == Kind::PrintWidth(512)));
        assert_eq!(rasters(&data)[0].0, 64);
        // 512 dots at 180 dpi are as wide as 576 at 203 dpi.
        assert!(desk.text().contains("about 72 x"));
        // Another printer: the same picture is converted again.
        desk.fixture.printer = printer("RP58");
        desk.fixture.width_dots = 384;
        assert_eq!(rasters(&desk.print())[0].0, 48);
        assert!(desk.text().contains("Check the paper width"));
        desk.fixture
            .settings
            .set("paper_width", SettingValue::Number(58))
            .unwrap();
        assert!(!desk.text().contains("Check the paper width"));
    }

    #[test]
    fn printing_waits_for_the_newest_dots() {
        let mut desk = Desk::new("wait");
        let path = desk.file("dot.png", (8, 8), |_, _| 0);
        desk.drop_files(&[&path]);
        assert!(desk.can_print());
        // A real thread: until its result is there, nothing can be printed.
        let env = desk.fixture.env();
        let late = PageEnv {
            synchronous: false,
            ..env
        };
        let page = &mut desk.page;
        let ctx = egui::Context::default();
        page.choices.size = Size::PaperWidth;
        page.follow_workers(&ctx, &late);
        assert!(page.converter.is_running());
        page.choices.size = Size::Part(50);
        let button = desk.user.find("Print picture", &mut |ui| {
            page.print_ui(ui, &late).into_iter().collect()
        });
        assert!(!button.unwrap().enabled);
        while page
            .converted
            .as_ref()
            .is_none_or(|(done, _)| done.1 != page.choices)
        {
            page.follow_workers(&ctx, &late);
            std::thread::yield_now();
        }
        assert_eq!(rasters(&desk.print())[0].0, 36);
    }

    #[test]
    fn a_picture_that_is_too_tall_says_why() {
        let mut desk = Desk::new("tall");
        let path = desk.file("tall.png", (8, 200), |_, _| 0);
        desk.drop_files(&[&path]);
        desk.text();
        desk.choose("Size", "As wide as the paper");
        let text = desk.text();
        assert!(
            text.contains("cannot be printed: the image is 14400 dots tall"),
            "{text}"
        );
        assert!(!desk.can_print());
    }

    #[test]
    fn everything_can_be_reached_on_a_narrow_page() {
        let mut desk = Desk::new("narrow");
        desk.fixture.printer = printer("RP58");
        let name = "a rather long name of a picture file.png";
        let path = desk.file(name, (900, 700), |x, _| x as u8);
        desk.drop_files(&[&path]);
        desk.page.choices.size = Size::Part(80);
        desk.text();
        let env = desk.fixture.env();
        let page = &mut desk.page;
        assert_nothing_is_cut_off(&mut |ui| page.show(ui, &env));
        // And before a picture is open.
        page.picture = None;
        page.error = Some("cannot open C:\\Users\\somebody\\Pictures\\x.png".into());
        assert_nothing_is_cut_off(&mut |ui| page.show(ui, &env));
    }
}
