//! Test sheets: receipts that show what a printer really does.
//!
//! Every sheet says on paper how to read it and names the commands it tests,
//! so that a photo of it is a usable report. The sheets use text, image,
//! barcode and cut commands only and change no stored setting. They have not
//! been printed on an RP332; what they show there is the reason to have them.

use std::fmt;

use crate::bitmap::Bitmap;
use crate::codepage::{CodePage, TextEncoder};
use crate::font::{draw_text, Font};
use crate::receipt::wrap;
use crate::symbols::symbology;
use crate::{Align, BarcodeKind, CutMode, EscPos, QrErrorCorrection, ESC, GS};

/// Narrowest and widest paper the sheets are laid out for, in dots.
const WIDTHS: std::ops::RangeInclusive<u16> = 384..=1024;
/// Dots per millimetre at 203 dpi.
const MM: usize = 8;

/// The sheets that need nothing but the paper width.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sheet {
    Ruler,
    PrintHead,
    CodePages,
    Fonts,
    Codes,
    Density,
}

impl Sheet {
    pub const ALL: [Sheet; 6] = [
        Sheet::Ruler,
        Sheet::PrintHead,
        Sheet::CodePages,
        Sheet::Fonts,
        Sheet::Codes,
        Sheet::Density,
    ];

    /// Short name for a command line.
    pub const fn id(self) -> &'static str {
        match self {
            Sheet::Ruler => "ruler",
            Sheet::PrintHead => "head",
            Sheet::CodePages => "codepages",
            Sheet::Fonts => "fonts",
            Sheet::Codes => "codes",
            Sheet::Density => "density",
        }
    }

    /// The sheet with this [`Sheet::id`].
    pub fn from_id(id: &str) -> Option<Sheet> {
        Sheet::ALL
            .into_iter()
            .find(|s| s.id().eq_ignore_ascii_case(id))
    }

    pub const fn title(self) -> &'static str {
        match self {
            Sheet::Ruler => "Width ruler",
            Sheet::PrintHead => "Print head",
            Sheet::CodePages => "Code pages",
            Sheet::Fonts => "Fonts and sizes",
            Sheet::Codes => "Barcodes and QR codes",
            Sheet::Density => "Density",
        }
    }

    /// What the sheet is for and how to read it, as printed on it.
    pub const fn help(self) -> &'static str {
        match self {
            Sheet::Ruler => {
                "Both edge lines must be complete. If the right one is missing, the paper \
                 width is set too large or the left margin is not 0."
            }
            Sheet::PrintHead => {
                "Every dot prints alone once. A gap at the same place in both patterns is a \
                 dirty or dead dot. Switch the printer off, clean the head with alcohol and \
                 print this again."
            }
            Sheet::CodePages => {
                "The characters 80 to FF of each page. Compare them with the name of the page."
            }
            Sheet::Fonts => "Each line names its font, its width x height and its style.",
            Sheet::Codes => {
                "Scan each code. The text below a barcode comes from the printer (GS H 2)."
            }
            Sheet::Density => {
                "Neighbouring fields must differ, and the thin lines must be complete. If the \
                 dark fields run together, the density is set too high."
            }
        }
    }

    /// The bytes for paper with `width_dots` printable dots: 384 for 58 mm,
    /// 512 for 76 mm, 576 for 80 mm. Other widths are limited to 384 to 1024
    /// and rounded down to whole bytes.
    pub fn build(self, width_dots: u16) -> Vec<u8> {
        let mut p = Page::new(width_dots);
        p.out.bold(true);
        p.line(self.title());
        p.out.bold(false);
        p.text(self.help());
        p.out.feed(1);
        match self {
            Sheet::Ruler => p.ruler(),
            Sheet::PrintHead => p.print_head(),
            Sheet::CodePages => {
                for page in CodePage::ALL {
                    p.code_page(page.number(), page.name());
                }
            }
            Sheet::Fonts => p.fonts(),
            Sheet::Codes => p.codes(),
            Sheet::Density => p.density(),
        }
        p.finish()
    }
}

impl fmt::Display for Sheet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.title())
    }
}

/// The characters 80 to FF of one code page by its number, for pages that
/// are not in [`CodePage`] too.
pub fn code_page_table(number: u8, width_dots: u16) -> Vec<u8> {
    let mut p = Page::new(width_dots);
    let name = CodePage::from_number(number).map_or("(no name known here)", CodePage::name);
    p.code_page(number, name);
    p.finish()
}

/// A slip with a large name, to find out which printer a name belongs to.
///
/// `details` are pairs such as `("Port", "USB001")`. Control characters are
/// removed, characters the printer does not have print as `?`, and long texts
/// are cut off, so names read from devices are safe here.
pub fn name_slip(name: &str, details: &[(&str, &str)], width_dots: u16) -> Vec<u8> {
    let clean = |text: &str, max: usize| -> String {
        let text: String = text
            .chars()
            .map(|c| if c.is_whitespace() { ' ' } else { c })
            .filter(|c| !c.is_control())
            .collect();
        text.trim().chars().take(max).collect()
    };
    let mut p = Page::new(width_dots);
    p.line("Which printer is this?");
    p.out.feed(1);
    let name = clean(name, 64);
    // As large as the name allows on one line, or twice the size on several.
    let one_line = p.columns() / name.chars().count().max(1);
    let size = one_line.clamp(2, 4);
    p.out.align(Align::Center);
    p.size(size, size);
    for line in wrap(&name, p.columns() / size) {
        p.line(&line);
    }
    p.size(1, 1);
    p.out.align(Align::Left).feed(1);
    for (label, value) in details.iter().take(20) {
        p.text(&format!("{}: {}", clean(label, 32), clean(value, 200)));
    }
    p.finish()
}

struct Page {
    out: EscPos,
    encoder: TextEncoder,
    /// Whole bytes, so that images fill the width.
    width: usize,
}

impl Page {
    fn new(width_dots: u16) -> Self {
        let width = width_dots.clamp(*WIDTHS.start(), *WIDTHS.end()) / 8 * 8;
        let [low, high] = width.to_le_bytes();
        let mut out = EscPos::new();
        out.init().raw(&[GS, b'W', low, high]);
        Page {
            out,
            encoder: TextEncoder::new(None),
            width: width.into(),
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.out.feed(3).feed_and_cut(CutMode::Partial, 0).init();
        self.out.into_bytes()
    }

    /// Characters of font A in normal size on one line.
    fn columns(&self) -> usize {
        self.width / Font::A.cell().0
    }

    /// One line that is known to fit.
    fn line(&mut self, text: &str) {
        let mut bytes = Vec::new();
        self.encoder.push(&mut bytes, text);
        bytes.push(b'\n');
        self.out.raw(&bytes);
    }

    /// Text that wraps.
    fn text(&mut self, text: &str) {
        for line in wrap(text, self.columns()) {
            self.line(&line);
        }
    }

    /// `GS ! n`, with the width in the high half.
    fn size(&mut self, width: usize, height: usize) {
        self.out
            .raw(&[GS, b'!', (width as u8 - 1) << 4 | (height as u8 - 1)]);
    }

    fn picture(&mut self, picture: &Bitmap) {
        let width = u16::try_from(picture.stride()).expect("at most 1024 dots");
        self.out
            .raster_image(width, picture.data())
            .expect("the picture has rows and at most 128 bytes per row");
    }

    fn blank_picture(&self, rows: usize) -> Bitmap {
        let mut picture =
            Bitmap::new(self.width as u16, Vec::new()).expect("the width is not zero");
        picture.grow(rows);
        picture
    }

    fn ruler(&mut self) {
        const ROWS: usize = 150;
        let mut p = self.blank_picture(ROWS);
        let mut column = |x: usize, rows: std::ops::Range<usize>| {
            for y in rows {
                p.set(x, y);
            }
        };
        column(0, 0..ROWS);
        column(self.width - 1, 0..ROWS);
        for x in (0..self.width).step_by(MM) {
            let long = match x / MM {
                n if n % 10 == 0 => 30,
                n if n % 5 == 0 => 22,
                _ => 14,
            };
            column(x, 26..26 + long);
            column(x + 1, 26..26 + long);
        }
        let papers = [
            (384, "58 mm: 384"),
            (512, "76 mm: 512"),
            (576, "80 mm: 576"),
        ];
        let papers = papers.iter().filter(|(dots, _)| *dots <= self.width);
        for (i, (dots, _)) in papers.clone().enumerate() {
            column(dots - 1, 62..94 + i * 20);
        }
        for cm in 1..self.width.div_ceil(10 * MM) {
            let label = (cm * 10).to_string();
            let half = label.len() * Font::B.cell().0 / 2;
            draw_text(&mut p, &label, Font::B, cm * 10 * MM - half, 4);
        }
        draw_text(&mut p, "mm", Font::B, 6, 4);
        for (i, (dots, label)) in papers.enumerate() {
            let left = dots - 4 - label.len() * Font::B.cell().0;
            draw_text(&mut p, label, Font::B, left, 76 + i * 20);
        }
        self.picture(&p);
        self.out.feed(1);
        for (font, name) in [(Font::A, "A"), (Font::B, "B")] {
            let columns = self.width / font.cell().0;
            self.line(&format!("Font {name}: {columns} characters per line"));
            self.out.font(u8::from(font == Font::B));
            let tens: String = (1..=columns)
                .map(|n| match n % 10 {
                    0 => char::from(b'0' + (n / 10 % 10) as u8),
                    _ => ' ',
                })
                .collect();
            let ones: String = (1..=columns)
                .map(|n| char::from(b'0' + (n % 10) as u8))
                .collect();
            self.line(tens.trim_end());
            self.line(&ones);
            self.out.font(0);
        }
    }

    fn print_head(&mut self) {
        // Dots that print together are 16 apart, each for 6 rows.
        const STEP: usize = 16;
        const ROWS: usize = 6;
        const TALL: usize = STEP * ROWS;
        let mut p = self.blank_picture(24 + 2 * (TALL + 8) + 8);
        for x in (0..self.width).step_by(80) {
            draw_text(&mut p, &x.to_string(), Font::B, x, 0);
            for y in 18..24 {
                p.set(x, y);
            }
        }
        for x in 0..self.width {
            let step = x % STEP;
            for row in 0..ROWS {
                p.set(x, 24 + step * ROWS + row);
                p.set(x, 24 + TALL + 8 + (STEP - 1 - step) * ROWS + row);
            }
            // A thin bar over the whole width.
            for row in 0..8 {
                p.set(x, 24 + 2 * (TALL + 8) + row);
            }
        }
        self.picture(&p);
    }

    fn code_page(&mut self, number: u8, name: &str) {
        self.line(&format!("ESC t {number}  {name}"));
        // Raw bytes on purpose: the sheet shows what the printer does with
        // them, also for bytes the page does not define.
        self.out
            .chinese_mode(false)
            .raw(&[ESC, b't', number])
            .raw(&[ESC, b'3', 24]);
        self.encoder.forget_page();
        let per_line = if self.columns() >= 36 { 32 } else { 16 };
        for start in (0x80..=0xFF).step_by(per_line) {
            let row: Vec<u8> = (start..start + per_line).map(|b| b as u8).collect();
            self.out
                .raw(format!("{start:02X} ").as_bytes())
                .raw(&row)
                .feed(1);
        }
        self.out.raw(&[ESC, b'2']);
    }

    fn fonts(&mut self) {
        for (font, name) in [(Font::A, "A"), (Font::B, "B")] {
            for (width, height) in [(1, 1), (2, 1), (1, 2), (2, 2), (3, 3), (4, 4)] {
                self.out.font(u8::from(font == Font::B));
                self.size(width, height);
                self.line(&format!("{name} {width}x{height}"));
            }
            self.size(1, 1);
            self.line("ABCDEFGHIJKLMNOPQRSTUVWXYZ");
            self.line("abcdefghijklmnopqrstuvwxyz");
            self.line("0123456789 .,:;!?+-*/=%&@#$()");
        }
        self.out.font(0);
        self.out.bold(true);
        self.line("Bold (ESC E 1)");
        self.out.bold(false);
        self.out.underline(1);
        self.line("Underline 1 dot (ESC - 1)");
        self.out.underline(2);
        self.line("Underline 2 dots (ESC - 2)");
        self.out.underline(0);
        self.out.inverse(true);
        self.line(" White on black (GS B 1) ");
        self.out.inverse(false);
        for (align, name) in [
            (Align::Left, "Left"),
            (Align::Center, "Center"),
            (Align::Right, "Right"),
        ] {
            self.out.align(align);
            self.line(name);
        }
        self.out.align(Align::Left);
    }

    fn codes(&mut self) {
        // Known good data. All fit 384 dots with bars of 2 dots.
        let codes: [(BarcodeKind, &str, &[u8]); 9] = [
            (BarcodeKind::UpcA, "UPC-A", b"036000291452"),
            (BarcodeKind::UpcE, "UPC-E", b"042100005264"),
            (BarcodeKind::Ean13, "EAN-13", b"4006381333931"),
            (BarcodeKind::Ean8, "EAN-8", b"73513537"),
            (BarcodeKind::Code39, "CODE39", b"ABC-123"),
            (BarcodeKind::Itf, "ITF", b"1234567890"),
            (BarcodeKind::Codabar, "CODABAR", b"A123456B"),
            (BarcodeKind::Code93, "CODE93", b"ABC-123"),
            (BarcodeKind::Code128, "CODE128", b"{BAbc-123"),
        ];
        self.out.raw(&[GS, b'H', 2, GS, b'f', 0]);
        for (kind, name, data) in codes {
            let id = 65 + symbology(kind);
            self.line(&format!("{name}  GS k {id}"));
            self.out
                .raw(&[GS, b'h', 50, GS, b'w', 2, GS, b'k', id, data.len() as u8])
                .raw(data)
                .feed_dots(8);
        }
        for size in [3, 5] {
            self.line(&format!("QR code, {size} dots per module"));
            self.out
                .qr(b"https://example.com/", size, QrErrorCorrection::Medium)
                .expect("a short text fits every QR code");
            self.out.feed_dots(8);
        }
    }

    fn density(&mut self) {
        // 16 grey levels in two rows of eight fields. The black fields are
        // an eighth of the width, so they do not strain the power supply.
        const ORDER: [[usize; 4]; 4] =
            [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        const FIELD: usize = 56;
        const ROW: usize = FIELD + 20;
        let pitch = self.width / 8;
        let mut p = self.blank_picture(2 * ROW);
        for level in 1..=16 {
            let (column, row) = ((level - 1) % 8, (level - 1) / 8);
            let (left, top) = (column * pitch, row * ROW);
            for y in 0..FIELD {
                for x in 0..pitch - 6 {
                    if ORDER[y % 4][x % 4] < level {
                        p.set(left + x, top + y);
                    }
                }
            }
            let label = format!("{}%", level * 100 / 16);
            draw_text(&mut p, &label, Font::B, left, top + FIELD + 1);
        }
        self.picture(&p);
        self.out.feed(1);
        self.line("Lines of 1, 2 and 3 dots");
        let mut p = self.blank_picture(64);
        let half = self.width / 2;
        for (i, thick) in [1, 2, 3].into_iter().enumerate() {
            for x in 0..half - 8 {
                // Lying lines on the left, with gaps as wide as the lines.
                for y in (0..20).filter(|y| y / thick % 2 == 0) {
                    p.set(x, i * 22 + y);
                }
            }
            let third = (half - 16) / 3;
            for x in (0..third - 8).filter(|x| x / thick % 2 == 0) {
                for y in 0..64 {
                    p.set(half + i * third + x, y);
                }
            }
        }
        self.picture(&p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{decode, Kind};
    use crate::guard;
    use crate::render::{self, render};

    fn draw(bytes: &[u8], width_dots: u16) -> render::Page {
        let options = render::Options {
            width_dots,
            ..render::Options::default()
        };
        render(bytes, &options).unwrap()
    }

    fn check(bytes: &[u8], width: u16, what: &str) -> render::Page {
        assert!(guard::inspect(bytes).findings().is_empty(), "{what}");
        for command in decode(bytes) {
            assert!(
                !matches!(
                    command.kind,
                    Kind::Unknown | Kind::Other(_) | Kind::Setup(_) | Kind::NvWrite(_)
                ),
                "{what}: {command}"
            );
        }
        let page = draw(bytes, width);
        assert!(page.notes().is_empty(), "{what}: {:?}", page.notes());
        assert_eq!(page.cuts().len(), 1, "{what}");
        page
    }

    #[test]
    fn every_sheet_is_clean_on_every_paper() {
        for sheet in Sheet::ALL {
            assert_eq!(Sheet::from_id(sheet.id()), Some(sheet));
            for width in [384, 512, 576] {
                let page = check(&sheet.build(width), width, sheet.id());
                assert!(page.text().starts_with(sheet.title()));
                // The code page tables are the longest, still under 30 cm on
                // wide paper; the others are under 20 cm.
                let limit = match (sheet, width) {
                    (Sheet::CodePages, 384) => 500,
                    (Sheet::CodePages, _) => 300,
                    _ => 200,
                };
                let mm = page.paper_dots() / MM;
                assert!(mm < limit, "{sheet} on {width} dots is {mm} mm long");
            }
            // Odd widths are made to fit.
            for width in [0, 1, 500, u16::MAX] {
                assert!(!sheet.build(width).is_empty());
            }
        }
        assert_eq!(Sheet::from_id("nope"), None);
    }

    #[test]
    fn the_ruler_reaches_both_edges() {
        for width in [384, 576] {
            let bytes = Sheet::Ruler.build(width);
            let data = decode(&bytes)
                .find_map(|c| match c.kind {
                    Kind::Raster { data, .. } => Some(data.to_vec()),
                    _ => None,
                })
                .unwrap();
            let ruler = Bitmap::new(width, data).unwrap();
            for y in 0..ruler.height() {
                assert!(ruler.is_black(0, y) && ruler.is_black(usize::from(width) - 1, y));
            }
        }
        let page = draw(&Sheet::Ruler.build(576), 576);
        assert!(page.text().contains("Font A: 48 characters"));
        assert!(page.text().contains("Font B: 64 characters"));
    }

    #[test]
    fn every_dot_prints_alone_in_both_patterns() {
        let bytes = Sheet::PrintHead.build(576);
        let data = decode(&bytes)
            .find_map(|c| match c.kind {
                Kind::Raster { data, .. } => Some(data.to_vec()),
                _ => None,
            })
            .unwrap();
        let picture = Bitmap::new(576, data).unwrap();
        for top in [24, 24 + 96 + 8] {
            for x in 0..576 {
                let rows: Vec<usize> = (top..top + 96)
                    .filter(|y| picture.is_black(x, *y))
                    .collect();
                assert_eq!(rows.len(), 6, "dot {x}");
                for y in rows {
                    assert!(!picture.is_black(x + 1, y));
                }
            }
        }
    }

    #[test]
    fn code_page_tables() {
        let page = draw(&code_page_table(19, 576), 576);
        assert!(page.text().starts_with("ESC t 19  PC858\n80 \u{C7}"));
        // A number without a table here prints too. Rongta's list has a name
        // for this one (Thai), so the sheet must not say that it has none.
        let page = draw(&code_page_table(26, 384), 384);
        assert!(page
            .text()
            .starts_with("ESC t 26  (no name known here)\n80 "));
    }

    #[test]
    fn name_slips_take_any_name() {
        let details = [("Port", "USB001"), ("Serial", "GD1\x1B@\x1Fw")];
        let page = check(&name_slip("Kitchen", &details, 576), 576, "slip");
        assert!(page.text().contains("Kitchen"));
        assert!(page.text().contains("Port: USB001\nSerial: GD1@w\n"));
        for name in [
            "",
            " ",
            "\x1B@",
            "\u{4e2d}\u{6587}",
            &"long name ".repeat(50),
        ] {
            for width in [384, 576] {
                check(&name_slip(name, &[], width), width, name);
            }
        }
        // Four times the size for a short name.
        let bytes = name_slip("Bar", &[], 576);
        assert!(bytes.windows(3).any(|w| w == b"\x1D!\x33"));
    }
}
