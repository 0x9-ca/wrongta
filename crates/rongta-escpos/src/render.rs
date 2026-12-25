//! Draw an ESC/POS stream as the receipt it prints, without a printer.
//!
//! [`render`] follows the stream command by command and draws into a black
//! and white picture, one picture dot per printer dot. [`Page::text`] gives
//! the same receipt as plain text.
//!
//! This is a preview, not a proof. It differs from paper in known ways:
//!
//! * The printer's letters have other shapes (see `font.rs` for the origin of
//!   these); their cells have the same size.
//! * The defaults after `ESC @` are those of the ESC/POS standard: 30 dots
//!   line spacing, barcode height 162 and module width 3. They have not been
//!   measured on an RP332.
//! * A cut is a dashed line at the current position. The distance between
//!   print head and cutter, about a centimetre, is not modelled.
//! * Settings stored in the printer, such as paper save, are unknown here.
//! * Chinese characters and PDF417 codes are boxes of the right size, or an
//!   estimated one for PDF417.
//!
//! Whatever is left out or looks like a mistake is listed in [`Page::notes`].

use std::collections::HashMap;
use std::fmt;

use crate::bitmap::Bitmap;
use crate::codepage::CodePage;
use crate::decode::{decode, symbology_name, Command, Kind, RealTime};
use crate::font::{draw_text, glyph, missing_glyph, Font, Glyph};
use crate::qr::{self, QrCode};
use crate::symbols::Barcode;
use crate::QrErrorCorrection;

/// Default limit for the length of a page: 3 m at 203 dpi.
pub const DEFAULT_MAX_ROWS: usize = 24_000;
/// Widest paper that can be drawn, in dots.
pub const MAX_WIDTH_DOTS: u16 = 1024;

/// Line spacing after `ESC 2` and `ESC @`.
const DEFAULT_LINE_SPACING: usize = 30;
/// More items than this on one line are not drawn. A line of the widest
/// paper holds 113 characters; only streams that print on one spot again and
/// again need more.
const MAX_ITEMS_PER_LINE: usize = 256;
/// Rows a dashed cut line takes up in the picture.
const CUT_ROWS: usize = 3;
/// Different notes kept for one page.
const MAX_NOTES: usize = 100;
/// Images and codes named in the text. One that is printed takes at least
/// one row, so only streams with many that are not printed reach this.
const MAX_LABELS: usize = DEFAULT_MAX_ROWS;

/// What to assume about the printer.
#[derive(Debug, Clone)]
pub struct Options {
    /// Printable width: 384 dots for 58 mm paper, 512 for 76 mm, 576 for
    /// 80 mm, all at 203 dpi.
    pub width_dots: u16,
    /// A longer page is an error, which bounds the memory.
    pub max_rows: usize,
    /// Whether the printer is in Chinese mode after a reset, where bytes from
    /// `80` up print Chinese characters until `FS .` is sent. Rongta's RP80
    /// command set says it is not; what an RP332 does has not been checked.
    /// `true`, the default, shows the worse case, so that text which only
    /// prints right by luck is noticed.
    pub chinese_mode: bool,
    /// The logos stored in the printer, slot 1 first.
    pub logos: Vec<Bitmap>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            width_dots: 576,
            max_rows: DEFAULT_MAX_ROWS,
            chinese_mode: true,
            logos: Vec::new(),
        }
    }
}

/// Something the preview leaves out or that will not print as intended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    /// Position in the stream where it happened first.
    pub offset: usize,
    pub text: String,
    /// How often it happened.
    pub count: usize,
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: {}", self.offset, self.text)?;
        if self.count > 1 {
            write!(f, " ({} times)", self.count)?;
        }
        Ok(())
    }
}

/// A drawn receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    bitmap: Bitmap,
    text: String,
    notes: Vec<Note>,
    cuts: Vec<usize>,
}

impl Page {
    /// The picture. It has no rows if nothing was printed.
    pub fn bitmap(&self) -> &Bitmap {
        &self.bitmap
    }

    /// The receipt as text. Images and codes are named in brackets.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What the picture does not show, in the order of appearance.
    pub fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// Rows of the picture at which the paper is cut.
    pub fn cuts(&self) -> &[usize] {
        &self.cuts
    }

    /// Paper length in dots, without the rows of the drawn cut lines.
    pub fn paper_dots(&self) -> usize {
        self.bitmap.height() - self.cuts.len() * CUT_ROWS
    }
}

/// The stream cannot be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RenderError {
    /// The page gets longer than [`Options::max_rows`].
    TooLong { offset: usize, max_rows: usize },
    /// [`Options::width_dots`] is 0 or above [`MAX_WIDTH_DOTS`].
    Width(u16),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RenderError::TooLong { offset, max_rows } => write!(
                f,
                "the receipt is longer than {max_rows} dots (reached at byte {offset})"
            ),
            RenderError::Width(width) => {
                write!(
                    f,
                    "paper width {width} is outside 1..={MAX_WIDTH_DOTS} dots"
                )
            }
        }
    }
}

impl std::error::Error for RenderError {}

/// Draw `data` on paper of the given width.
pub fn render(data: &[u8], options: &Options) -> Result<Page, RenderError> {
    if !(1..=MAX_WIDTH_DOTS).contains(&options.width_dots) {
        return Err(RenderError::Width(options.width_dots));
    }
    let mut r = Renderer::new(options);
    for command in decode(data) {
        r.offset = command.offset;
        r.run(&command)?;
    }
    r.finish()
}

/// Everything `ESC @` resets.
#[derive(Clone)]
struct Modes {
    align: u8,
    bold: bool,
    double_strike: bool,
    underline: usize,
    inverse: bool,
    width: usize,
    height: usize,
    font: Font,
    /// Extra dots to the right of a character.
    spacing: usize,
    line_spacing: usize,
    left_margin: usize,
    print_width: usize,
    code_page: u8,
    chinese: bool,
    /// Tab stops in dots; `None` for every eight characters.
    tabs: Option<Vec<usize>>,
    barcode_height: usize,
    barcode_width: u8,
    barcode_text: u8,
    barcode_font: Font,
    qr_module: usize,
    qr_level: QrErrorCorrection,
    pdf: Pdf417,
    /// Content of `GS ( k` for each kind of code.
    symbols: HashMap<u8, Vec<u8>>,
    /// Kind of code `ESC Z` prints.
    matrix_kind: Option<u8>,
    image: Option<Bitmap>,
    graphics: Option<(Bitmap, usize, usize)>,
}

impl Modes {
    fn new(options: &Options) -> Self {
        Modes {
            align: 0,
            bold: false,
            double_strike: false,
            underline: 0,
            inverse: false,
            width: 1,
            height: 1,
            font: Font::A,
            spacing: 0,
            line_spacing: DEFAULT_LINE_SPACING,
            left_margin: 0,
            print_width: usize::from(options.width_dots),
            code_page: 0,
            chinese: options.chinese_mode,
            tabs: None,
            barcode_height: 162,
            barcode_width: 3,
            barcode_text: 0,
            barcode_font: Font::A,
            qr_module: 3,
            qr_level: QrErrorCorrection::Low,
            pdf: Pdf417::default(),
            symbols: HashMap::new(),
            matrix_kind: None,
            image: None,
            graphics: None,
        }
    }
}

/// Settings of the PDF417 functions of `GS ( k`.
#[derive(Clone)]
struct Pdf417 {
    columns: usize,
    rows: usize,
    truncated: bool,
    module: usize,
    row_height: usize,
    level: Option<u32>,
}

impl Default for Pdf417 {
    fn default() -> Self {
        Pdf417 {
            columns: 0,
            rows: 0,
            truncated: false,
            module: 3,
            row_height: 3,
            level: None,
        }
    }
}

impl Pdf417 {
    /// Estimated size in dots. The printer chooses rows and compaction
    /// itself, so this can be off by a few rows.
    fn size(&self, data: &[u8], width: usize) -> (usize, usize) {
        let digits = data.iter().all(u8::is_ascii_digit);
        let content = if digits {
            data.len().div_ceil(44) + data.len() * 15 / 44
        } else if data.is_ascii() {
            data.len().div_ceil(2) + 1
        } else {
            data.len() * 5 / 6 + 6
        };
        let level = self.level.unwrap_or(match content {
            0..=40 => 2,
            41..=160 => 3,
            161..=320 => 4,
            _ => 5,
        });
        let codewords = 1 + content + (2 << level.min(8));
        let module = self.module.max(1);
        // Start, stop and the two row indicators; truncated codes leave the
        // right half out.
        let ends = if self.truncated { 35 } else { 69 };
        let most = (width / module).saturating_sub(ends) / 17;
        let columns = match self.columns {
            0 => most.clamp(1, 30),
            n => n,
        };
        let rows = match self.rows {
            0 => codewords.div_ceil(columns).clamp(3, 90),
            n => n,
        };
        (
            (columns * 17 + ends) * module,
            rows * self.row_height.max(1) * module,
        )
    }
}

/// Something placed on the current line.
struct Item {
    /// Position from the left margin.
    x: usize,
    width: usize,
    height: usize,
    /// For the text rendering.
    text: char,
    ink: Ink,
}

enum Ink {
    Character {
        glyph: Glyph,
        cell: (usize, usize),
        scale: (usize, usize),
        bold: bool,
        underline: usize,
        inverse: bool,
    },
    /// Frame for a Chinese character.
    Box,
    Picture(Bitmap),
}

struct Renderer<'a> {
    options: &'a Options,
    modes: Modes,
    page: Bitmap,
    /// Next free row.
    y: usize,
    x: usize,
    line: Vec<Item>,
    logos: Vec<Bitmap>,
    /// Shapes drawn so far.
    glyphs: HashMap<(char, Font), Glyph>,
    text: String,
    /// Images and codes named in `text`.
    labels: usize,
    notes: Vec<Note>,
    cuts: Vec<usize>,
    offset: usize,
}

impl<'a> Renderer<'a> {
    fn new(options: &'a Options) -> Self {
        Renderer {
            options,
            modes: Modes::new(options),
            page: Bitmap::new(options.width_dots, Vec::new()).expect("the width was checked"),
            y: 0,
            x: 0,
            line: Vec::new(),
            logos: options.logos.clone(),
            glyphs: HashMap::new(),
            text: String::new(),
            labels: 0,
            notes: Vec::new(),
            cuts: Vec::new(),
            offset: 0,
        }
    }

    fn finish(mut self) -> Result<Page, RenderError> {
        if !self.line.is_empty() {
            self.note("the last line has no line feed, so the printer keeps it until the next one");
            self.print_line(0)?;
        }
        Ok(Page {
            bitmap: self.page,
            text: self.text,
            notes: self.notes,
            cuts: self.cuts,
        })
    }

    fn note(&mut self, text: impl Into<String>) {
        let text = text.into();
        if let Some(old) = self.notes.iter_mut().find(|n| n.text == text) {
            old.count += 1;
        } else if self.notes.len() < MAX_NOTES {
            self.notes.push(Note {
                offset: self.offset,
                text,
                count: 1,
            });
        }
    }

    /// Width in which text and images are placed.
    fn area(&self) -> usize {
        let paper = usize::from(self.options.width_dots);
        paper
            .saturating_sub(self.modes.left_margin)
            .min(self.modes.print_width)
    }

    /// First column of something `width` dots wide, from the paper's edge.
    fn aligned(&self, width: usize) -> usize {
        let free = self.area().saturating_sub(width);
        self.modes.left_margin
            + match self.modes.align {
                1 => free / 2,
                2 => free,
                _ => 0,
            }
    }

    /// Move down, growing the page.
    fn advance(&mut self, rows: usize) -> Result<(), RenderError> {
        let end = self.y + rows;
        if end > self.options.max_rows {
            return Err(RenderError::TooLong {
                offset: self.offset,
                max_rows: self.options.max_rows,
            });
        }
        self.y = end;
        self.page.grow(end);
        Ok(())
    }

    fn run(&mut self, command: &Command<'_>) -> Result<(), RenderError> {
        match command.kind {
            Kind::Text(text) => self.print_text(text)?,
            Kind::LineFeed => self.print_line(self.modes.line_spacing)?,
            Kind::FeedDots(n) => self.print_line(n.into())?,
            Kind::FeedLines(n) => self.feed_lines(n.into())?,
            Kind::Tab => self.tab(),
            Kind::CarriageReturn | Kind::Control(_) | Kind::Query(_) => {}

            Kind::Init => {
                if !self.line.is_empty() {
                    self.note("ESC @ discards the text before it, which has no line feed");
                    self.line.clear();
                }
                self.x = 0;
                self.modes = Modes::new(self.options);
            }
            Kind::Align(n) => {
                if self.at_line_start("alignment") {
                    if let Some(n) = small(n, 2) {
                        self.modes.align = n;
                    }
                }
            }
            Kind::LeftMargin(n) => {
                if self.at_line_start("left margin") {
                    self.modes.left_margin = n.into();
                }
            }
            Kind::PrintWidth(n) => {
                if self.at_line_start("print width") {
                    self.modes.print_width = n.into();
                }
            }
            Kind::Bold(on) => self.modes.bold = on,
            Kind::DoubleStrike(on) => self.modes.double_strike = on,
            Kind::Underline(n) => {
                if let Some(n) = small(n, 2) {
                    self.modes.underline = n.into();
                }
            }
            Kind::Inverse(on) => self.modes.inverse = on,
            Kind::Size { width, height } => {
                self.modes.width = width.into();
                self.modes.height = height.into();
            }
            Kind::PrintMode(n) => {
                self.modes.font = font_number(n & 1);
                self.modes.bold = n & 0x08 != 0;
                self.modes.height = if n & 0x10 != 0 { 2 } else { 1 };
                self.modes.width = if n & 0x20 != 0 { 2 } else { 1 };
                self.modes.underline = usize::from(n & 0x80 != 0);
            }
            Kind::Font(n) => match small(n, 1) {
                Some(n) => self.modes.font = font_number(n),
                None => self.note("only the fonts A and B are drawn"),
            },
            Kind::CharacterSpacing(n) => self.modes.spacing = n.into(),
            Kind::LineSpacing(n) => {
                self.modes.line_spacing = n.map_or(DEFAULT_LINE_SPACING, usize::from);
            }
            Kind::CodePage(n) => self.modes.code_page = n,
            Kind::ChineseMode(on) => self.modes.chinese = on,
            Kind::Position(n) => self.go_to(n.into()),
            Kind::MovePosition(n) => match self.x.checked_add_signed(n.into()) {
                Some(x) => self.go_to(x),
                None => self.note("a position left of the margin is ignored"),
            },
            Kind::TabStops(columns) => {
                let step = self.character_width();
                self.modes.tabs = Some(columns.iter().map(|c| usize::from(*c) * step).collect());
            }

            Kind::Raster {
                mode,
                width_bytes,
                data,
                ..
            } => {
                self.end_line("an image")?;
                if width_bytes == 0 || data.is_empty() {
                    return Ok(());
                }
                let Some(width) = width_bytes.checked_mul(8) else {
                    self.note("an image is wider than any printer");
                    return Ok(());
                };
                let picture =
                    Bitmap::new(width, data.to_vec()).expect("the decoder checked the length");
                self.print_picture(&picture, scale(mode), "image")?;
            }
            Kind::ColumnBitmap {
                mode,
                columns,
                data,
            } => self.place_columns(mode, columns.into(), data),
            Kind::DefineImage {
                width_units,
                height_units,
                data,
            } => {
                self.modes.image =
                    Bitmap::from_columns(width_units.into(), height_units.into(), data);
            }
            Kind::PrintImage(mode) => {
                self.end_line("an image")?;
                match self.modes.image.take() {
                    Some(image) => {
                        self.print_picture(&image, scale(mode), "image")?;
                        self.modes.image = Some(image);
                    }
                    None => self.note("GS / prints nothing because no image is loaded"),
                }
            }
            Kind::DefineLogos { data, .. } => self.define_logos(data),
            Kind::PrintLogo { slot, mode } => self.print_logo(slot, mode)?,
            Kind::Graphics { function, data } => self.graphics(function, data)?,

            Kind::BarcodeHeight(n) => self.modes.barcode_height = usize::from(n.max(1)),
            Kind::BarcodeWidth(n) => self.modes.barcode_width = n.clamp(1, 6),
            Kind::BarcodeText(n) => {
                if let Some(n) = small(n, 3) {
                    self.modes.barcode_text = n;
                }
            }
            Kind::BarcodeTextFont(n) => self.modes.barcode_font = font_number(n & 1),
            Kind::Barcode { symbology, data } => self.barcode(symbology, data)?,
            Kind::Symbol {
                code,
                function,
                data,
            } => self.symbol(code, function, data)?,
            Kind::MatrixKind(n) => self.modes.matrix_kind = Some(n),
            Kind::MatrixCode {
                level,
                module,
                data,
                ..
            } => {
                self.end_line("a code")?;
                if self.modes.matrix_kind == Some(1) {
                    let level = match level {
                        b'M' | 1 => QrErrorCorrection::Medium,
                        b'Q' | 2 => QrErrorCorrection::Quartile,
                        b'H' | 3 => QrErrorCorrection::High,
                        _ => QrErrorCorrection::Low,
                    };
                    self.qr(data, level, module.into())?;
                } else {
                    self.placeholder("2D code", 200, 200)?;
                }
            }

            Kind::Cut { full, feed } => {
                self.end_line("the cut")?;
                self.advance(feed.unwrap_or(0).into())?;
                self.cut(full)?;
            }
            Kind::Drawer { .. } | Kind::RealTime(RealTime::DrawerPulse { .. }) => {
                self.note("opens the cash drawer");
            }
            Kind::Buzzer { .. } => self.note("beeps"),
            Kind::Listening(true) => {}
            Kind::Listening(false) => {
                self.note("a printer ignores everything after ESC = 0 until ESC = 1");
            }
            Kind::Italic(true) => self.note("italic is not drawn; ESC/POS does not have it"),
            Kind::UpsideDown(true) => self.note("upside-down printing is drawn upright"),
            Kind::Rotate(n) if small(n, 2) != Some(0) => {
                self.note("turned characters are drawn upright");
            }
            Kind::CharacterSet(n) if n != 0 => {
                self.note(format!("national character set {n} is not drawn"));
            }
            Kind::PageMode(true) => {
                self.note("page mode is drawn as normal lines; the RP332 ignores it");
            }
            Kind::PageMode(false)
            | Kind::Italic(false)
            | Kind::UpsideDown(false)
            | Kind::Rotate(_)
            | Kind::CharacterSet(_)
            | Kind::Smoothing(_)
            | Kind::ChinesePrintMode(_)
            | Kind::PanelButtons(_) => {}
            // Everything else either changes nothing on paper or cannot be
            // shown; the reader decides.
            _ => self.note(format!(
                "not drawn: {} ({})",
                command.notation(),
                command.describe()
            )),
        }
        Ok(())
    }

    /// Some modes only change at the start of a line; elsewhere the printer
    /// ignores the command.
    fn at_line_start(&mut self, what: &str) -> bool {
        if !self.line.is_empty() {
            self.note(format!(
                "{what} in the middle of a line is ignored by the printer"
            ));
        }
        self.line.is_empty()
    }

    // -- Text ---------------------------------------------------------------

    fn character_width(&self) -> usize {
        (self.modes.font.cell().0 + self.modes.spacing) * self.modes.width
    }

    fn print_text(&mut self, text: &[u8]) -> Result<(), RenderError> {
        let mut bytes = text.iter().copied().peekable();
        while let Some(b) = bytes.next() {
            if self.modes.chinese && b >= 0x80 {
                // Two bytes form one character, 24 dots wide.
                if bytes.next_if(|b| *b >= 0x40).is_some() {
                    self.note(
                        "bytes from 80 up print Chinese characters in Chinese mode, drawn as boxes",
                    );
                    let (w, h) = (24 * self.modes.width, 24 * self.modes.height);
                    self.place('\u{25A1}', w, h, Ink::Box)?;
                } else {
                    self.note("half of a Chinese character is not printed");
                }
                continue;
            }
            let c = match (b, CodePage::from_number(self.modes.code_page)) {
                (0x20..=0x7E, _) => Some(char::from(b)),
                (_, Some(page)) => page.decode_byte(b),
                (_, None) => {
                    self.note(format!(
                        "code page {} is not known, its characters are drawn as boxes",
                        self.modes.code_page
                    ));
                    None
                }
            };
            let glyph = self.glyph(c);
            let m = &self.modes;
            let ink = Ink::Character {
                glyph,
                cell: m.font.cell(),
                scale: (m.width, m.height),
                bold: m.bold || m.double_strike,
                underline: if m.inverse { 0 } else { m.underline },
                inverse: m.inverse,
            };
            let size = (self.character_width(), m.font.cell().1 * m.height);
            self.place(
                c.unwrap_or(char::REPLACEMENT_CHARACTER),
                size.0,
                size.1,
                ink,
            )?;
        }
        Ok(())
    }

    fn glyph(&mut self, c: Option<char>) -> Glyph {
        let font = self.modes.font;
        *self
            .glyphs
            .entry((c.unwrap_or(char::REPLACEMENT_CHARACTER), font))
            .or_insert_with_key(|(c, font)| glyph(*c, *font).unwrap_or(missing_glyph(*font)))
    }

    /// Add something to the line, after a line break if it does not fit.
    fn place(
        &mut self,
        text: char,
        width: usize,
        height: usize,
        ink: Ink,
    ) -> Result<(), RenderError> {
        if self.x + width > self.area() && !self.line.is_empty() {
            self.print_line(self.modes.line_spacing)?;
        }
        if self.x + width > self.area() {
            self.x = 0;
            if width > self.area() {
                self.note("a character is wider than the print area");
                return Ok(());
            }
        }
        if self.line.len() >= MAX_ITEMS_PER_LINE {
            self.note("too many characters on one spot, the rest is not drawn");
            return Ok(());
        }
        self.line.push(Item {
            x: self.x,
            width,
            height,
            text,
            ink,
        });
        self.x += width;
        Ok(())
    }

    fn go_to(&mut self, x: usize) {
        if x > self.area() {
            self.note("a position outside the print area is ignored");
        } else {
            self.x = x;
        }
    }

    fn tab(&mut self) {
        let next = match &self.modes.tabs {
            Some(stops) => stops.iter().copied().find(|s| *s > self.x),
            None => Some((self.x / (self.character_width() * 8) + 1) * self.character_width() * 8),
        };
        match next.filter(|x| *x < self.area()) {
            Some(x) => self.x = x,
            None => self.note("a tab without a tab stop to the right is ignored"),
        }
    }

    /// Print what is on the line and move on by `feed` dots, or by the height
    /// of the line if that is more.
    fn print_line(&mut self, feed: usize) -> Result<(), RenderError> {
        let items = std::mem::take(&mut self.line);
        self.x = 0;
        if items.is_empty() {
            for _ in 0..feed.div_ceil(DEFAULT_LINE_SPACING) {
                self.text.push('\n');
            }
            return self.advance(feed);
        }
        let width = items.iter().map(|i| i.x + i.width).max().unwrap_or(0);
        let height = items.iter().map(|i| i.height).max().unwrap_or(0);
        let left = self.aligned(width);
        let top = self.y;
        self.advance(height.max(feed))?;
        self.text_line(&items, left);
        for item in &items {
            // Small characters stand on the same base line as large ones.
            draw_item(
                &mut self.page,
                item,
                left + item.x,
                top + height - item.height,
            );
        }
        Ok(())
    }

    fn feed_lines(&mut self, n: usize) -> Result<(), RenderError> {
        self.print_line(if n == 0 { 0 } else { self.modes.line_spacing })?;
        for _ in 1..n {
            self.print_line(self.modes.line_spacing)?;
        }
        Ok(())
    }

    /// Print waiting text before something that starts a line of its own.
    fn end_line(&mut self, before: &str) -> Result<(), RenderError> {
        if !self.line.is_empty() {
            self.note(format!(
                "the text before {before} has no line feed; a printer may ignore the command"
            ));
            self.print_line(self.modes.line_spacing)?;
        }
        self.x = 0;
        Ok(())
    }

    /// Append the line to the plain text. Columns are those of font A.
    fn text_line(&mut self, items: &[Item], left: usize) {
        let column = Font::A.cell().0;
        let mut line = String::new();
        let mut used = 0;
        let mut end = None;
        for item in items {
            if end != Some(item.x) {
                let want = (left + item.x) / column;
                line.extend(std::iter::repeat_n(' ', want.saturating_sub(used)));
                used = used.max(want);
            }
            match item.ink {
                Ink::Picture(_) => {
                    let label = format!("[image line, {} dots]", item.width);
                    used += label.len();
                    line.push_str(&label);
                }
                _ => {
                    line.push(item.text);
                    used += 1;
                }
            }
            end = Some(item.x + item.width);
        }
        self.text.push_str(line.trim_end());
        self.text.push('\n');
    }

    /// A line of its own for an image or code, aligned like it.
    fn label(&mut self, label: &str) {
        // A code that is not printed moves no paper, so `max_rows` does not
        // stop a stream full of them.
        if self.labels == MAX_LABELS {
            self.note("too many images and codes, the text does not name the rest");
            return;
        }
        self.labels += 1;
        let columns = self.area() / Font::A.cell().0;
        let free = columns.saturating_sub(label.chars().count());
        let indent = match self.modes.align {
            1 => free / 2,
            2 => free,
            _ => 0,
        } + self.modes.left_margin.min(self.options.width_dots.into()) / Font::A.cell().0;
        self.text.extend(std::iter::repeat_n(' ', indent));
        self.text.push_str(label);
        self.text.push('\n');
    }

    // -- Images -------------------------------------------------------------

    /// Print a picture on lines of its own.
    fn print_picture(
        &mut self,
        picture: &Bitmap,
        (sx, sy): (usize, usize),
        what: &str,
    ) -> Result<(), RenderError> {
        let (width, height) = (picture.width() * sx, picture.height() * sy);
        self.label(&format!("[{what} {width} x {height}]"));
        let left = self.aligned(width);
        let visible = width.min(self.area());
        if visible < width {
            self.note(format!(
                "an image is {} dots wider than the print area and is cut off",
                width - visible
            ));
        }
        let top = self.y;
        self.advance(height)?;
        for y in 0..picture.height() {
            let row = &picture.data()[y * picture.stride()..][..picture.stride()];
            for (i, byte) in row.iter().enumerate().filter(|(_, b)| **b != 0) {
                for x in (i * 8..i * 8 + 8).filter(|x| byte & (0x80 >> (x % 8)) != 0) {
                    for dx in (x * sx..x * sx + sx).filter(|dx| *dx < visible) {
                        for dy in 0..sy {
                            self.page.set(left + dx, top + y * sy + dy);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `ESC *` places its columns on the line like a character.
    fn place_columns(&mut self, mode: u8, columns: usize, data: &[u8]) {
        let bytes = if mode >= 32 { 3 } else { 1 };
        // Single density doubles the columns, the 8-dot modes print each dot
        // three rows high, so that every mode is 24 dots tall.
        let sx = if mode & 1 == 0 { 2 } else { 1 };
        let sy = if bytes == 1 { 3 } else { 1 };
        let room = self.area().saturating_sub(self.x);
        let width = (columns * sx).min(room);
        if width < columns * sx {
            self.note("an image line is wider than the print area and is cut off");
        }
        let Ok(dots) = u16::try_from(width) else {
            return;
        };
        if dots == 0 {
            return;
        }
        if self.line.len() >= MAX_ITEMS_PER_LINE {
            self.note("too many characters on one spot, the rest is not drawn");
            return;
        }
        let mut picture =
            Bitmap::new(dots, vec![0; width.div_ceil(8) * 24]).expect("whole rows of this width");
        for (column, bits) in data.chunks_exact(bytes).enumerate() {
            for row in (0..bytes * 8).filter(|r| bits[r / 8] & (0x80 >> (r % 8)) != 0) {
                for x in 0..sx {
                    for y in 0..sy {
                        picture.set(column * sx + x, row * sy + y);
                    }
                }
            }
        }
        self.line.push(Item {
            x: self.x,
            width,
            height: 24,
            text: ' ',
            ink: Ink::Picture(picture),
        });
        self.x += width;
    }

    fn define_logos(&mut self, mut data: &[u8]) {
        self.note("replaces all logos stored in the printer");
        self.logos.clear();
        while let [xl, xh, yl, yh, rest @ ..] = data {
            let width = u16::from_le_bytes([*xl, *xh]);
            let height = u16::from_le_bytes([*yl, *yh]);
            let len = usize::from(width) * usize::from(height) * 8;
            let Some((pixels, after)) = rest.split_at_checked(len) else {
                break;
            };
            // Keep the slot numbers even if one image has no size.
            let blank = || Bitmap::new(8, vec![0; 8]).expect("eight rows of one byte");
            self.logos
                .push(Bitmap::from_columns(width, height, pixels).unwrap_or_else(blank));
            data = after;
        }
    }

    fn print_logo(&mut self, slot: u8, mode: u8) -> Result<(), RenderError> {
        self.end_line("a stored logo")?;
        let index = usize::from(slot).wrapping_sub(1);
        if index < self.logos.len() {
            let logo = self.logos[index].clone();
            return self.print_picture(&logo, scale(mode), &format!("logo {slot}"));
        }
        self.note(format!(
            "stored logo {slot} is not known here; the box shows its place, not its size"
        ));
        self.placeholder(&format!("logo {slot}"), 200, 96)
    }

    /// The `GS ( L` functions that print an image right away.
    fn graphics(&mut self, function: u8, data: &[u8]) -> Result<(), RenderError> {
        match (function, data) {
            (112, [48, bx, by, 49, xl, xh, yl, yh, pixels @ ..]) => {
                let width = u16::from_le_bytes([*xl, *xh]);
                let rows = usize::from(u16::from_le_bytes([*yl, *yh]));
                let len = usize::from(width).div_ceil(8) * rows;
                let picture = pixels
                    .get(..len)
                    .and_then(|p| Bitmap::new(width, p.to_vec()).ok());
                self.modes.graphics =
                    picture.map(|p| (p, usize::from(bx & 3).max(1), usize::from(by & 3).max(1)));
            }
            (2 | 50, _) => {
                self.end_line("an image")?;
                match self.modes.graphics.take() {
                    Some((picture, sx, sy)) => {
                        self.print_picture(&picture, (sx, sy), "image")?;
                    }
                    None => self.note("no graphics are loaded"),
                }
            }
            _ => self.note(format!("graphics function {function} is not drawn")),
        }
        Ok(())
    }

    /// A box with a label in place of something that cannot be drawn.
    fn placeholder(&mut self, label: &str, width: usize, height: usize) -> Result<(), RenderError> {
        self.label(&format!("[{label}]"));
        let width = width.min(self.area());
        let left = self.aligned(width);
        let top = self.y;
        self.advance(height)?;
        for x in 0..width {
            for y in (0..2).chain(height.saturating_sub(2)..height) {
                self.page.set(left + x, top + y);
            }
        }
        for y in 0..height {
            for x in (0..2).chain(width.saturating_sub(2)..width) {
                self.page.set(left + x, top + y);
            }
        }
        let (w, h) = Font::A.cell();
        if label.len() * w + 8 <= width && h + 8 <= height {
            let at = left + (width - label.len() * w) / 2;
            draw_text(&mut self.page, label, Font::A, at, top + (height - h) / 2);
        }
        Ok(())
    }

    // -- Codes --------------------------------------------------------------

    fn barcode(&mut self, symbology: u8, data: &[u8]) -> Result<(), RenderError> {
        self.end_line("a barcode")?;
        let name = symbology_name(symbology);
        let code = match Barcode::from_command(symbology, data, self.modes.barcode_width) {
            Ok(code) => code,
            Err(_) if symbology > 8 => {
                self.note(format!("{name} barcodes are drawn as boxes"));
                let height = self.modes.barcode_height;
                return self.placeholder(name, 300, height);
            }
            Err(e) => {
                self.note(format!("the printer cannot print this {name} barcode: {e}"));
                self.label(&format!("[{name}: invalid data]"));
                return Ok(());
            }
        };
        let short_upc_e = symbology == 1 && !matches!(data.len(), 11 | 12);
        if short_upc_e || symbology == 6 && data != code.data() {
            self.note(format!(
                "Rongta's manual does not list this form of {name} data; the printer may not print it"
            ));
        }
        let width = code.width_dots() as usize;
        let font = self.modes.barcode_font;
        let bars = self.modes.barcode_height;
        let text_rows = font.cell().1 + 2;
        let above = self.modes.barcode_text & 1 != 0;
        let below = self.modes.barcode_text & 2 != 0;
        if width > self.area() {
            // Rongta's manual: a barcode wider than the print area is not
            // printed, the paper is only fed.
            self.note(format!(
                "the {name} barcode needs {width} dots but the print area has {}; \
                 the printer only feeds paper",
                self.area()
            ));
            self.label(&format!("[{name}: too wide]"));
            return self.advance(bars);
        }
        self.label(&format!("[{name}: {}]", code.text()));
        let left = self.aligned(width);
        let top = self.y + if above { text_rows } else { 0 };
        self.advance(bars + text_rows * (usize::from(above) + usize::from(below)))?;
        let mut x = left;
        for (i, w) in code.elements().iter().enumerate() {
            let w = usize::from(*w);
            if i % 2 == 0 {
                for x in x..x + w {
                    for y in top..top + bars {
                        self.page.set(x, y);
                    }
                }
            }
            x += w;
        }
        let text_width = code.text().chars().count() * font.cell().0;
        let text_left = (left + width / 2).saturating_sub(text_width / 2);
        if above {
            draw_text(
                &mut self.page,
                code.text(),
                font,
                text_left,
                top - text_rows,
            );
        }
        if below {
            draw_text(&mut self.page, code.text(), font, text_left, top + bars + 2);
        }
        Ok(())
    }

    /// The functions of `GS ( k`.
    fn symbol(&mut self, code: u8, function: u8, data: &[u8]) -> Result<(), RenderError> {
        match (code, function, data) {
            (_, 80, [_, content @ ..]) => {
                self.modes.symbols.insert(code, content.to_vec());
            }
            (49, 67, [n, ..]) if (1..=16).contains(n) => self.modes.qr_module = (*n).into(),
            (49, 69, [n, ..]) => {
                self.modes.qr_level = match n {
                    49 => QrErrorCorrection::Medium,
                    50 => QrErrorCorrection::Quartile,
                    51 => QrErrorCorrection::High,
                    _ => QrErrorCorrection::Low,
                };
            }
            (48, 65, [n, ..]) => self.modes.pdf.columns = usize::from(*n).min(30),
            (48, 66, [n, ..]) => self.modes.pdf.rows = usize::from(*n).min(90),
            (48, 70, [n, ..]) => self.modes.pdf.truncated = n & 1 != 0,
            (48, 67, [n, ..]) => self.modes.pdf.module = usize::from(*n).clamp(1, 8),
            (48, 68, [n, ..]) => self.modes.pdf.row_height = usize::from(*n).clamp(1, 8),
            (48, 69, [48, n, ..]) => self.modes.pdf.level = Some(u32::from(n.wrapping_sub(48))),
            (_, 81, _) => {
                self.end_line("a code")?;
                // The content stays loaded, so that it can be printed again.
                let Some(content) = self.modes.symbols.remove(&code) else {
                    self.note("a code without content is not printed");
                    return Ok(());
                };
                match code {
                    49 => self.qr(&content, self.modes.qr_level, self.modes.qr_module)?,
                    48 => self.pdf417(&content)?,
                    _ => {
                        self.note("this kind of code is drawn as a box");
                        self.placeholder("2D code", 200, 200)?;
                    }
                }
                self.modes.symbols.insert(code, content);
            }
            _ => {}
        }
        Ok(())
    }

    fn qr(
        &mut self,
        data: &[u8],
        level: QrErrorCorrection,
        module: usize,
    ) -> Result<(), RenderError> {
        let module = module.clamp(1, 16);
        // The size is known without drawing, so a code that does not fit
        // costs next to nothing.
        let width = match qr::modules(data, level) {
            Ok(n) => n * module,
            Err(e) => {
                self.note(format!("the QR code cannot be printed: {e}"));
                self.label("[QR code: too much data]");
                return Ok(());
            }
        };
        if width > self.area() {
            self.note(format!(
                "the QR code needs {width} dots but the print area has {}; it is not printed",
                self.area()
            ));
            self.label("[QR code: too wide]");
            return Ok(());
        }
        let Ok(code) = QrCode::new(data, level) else {
            return Ok(());
        };
        self.label(&format!("[QR code: {}]", printable(data)));
        let left = self.aligned(width);
        let top = self.y;
        self.advance(width)?;
        for y in 0..width {
            for x in (0..width).filter(|x| code.is_dark(x / module, y / module)) {
                self.page.set(left + x, top + y);
            }
        }
        Ok(())
    }

    fn pdf417(&mut self, data: &[u8]) -> Result<(), RenderError> {
        let (width, height) = self.modes.pdf.size(data, self.area());
        self.note("PDF417 codes are drawn as boxes of an estimated size");
        if width > self.area() {
            self.note(format!(
                "the PDF417 code needs {width} dots but the print area has {}; it is not printed",
                self.area()
            ));
            self.label("[PDF417: too wide]");
            return Ok(());
        }
        self.placeholder("PDF417", width, height)
    }

    // -- Cut ----------------------------------------------------------------

    fn cut(&mut self, full: bool) -> Result<(), RenderError> {
        let row = self.y;
        self.advance(CUT_ROWS)?;
        self.cuts.push(row);
        let (dash, gap) = if full { (16, 8) } else { (8, 8) };
        for x in (0..self.page.width()).filter(|x| x % (dash + gap) < dash) {
            self.page.set(x, row + CUT_ROWS / 2);
        }
        let name = if full { " full cut " } else { " partial cut " };
        let columns = self.page.width() / Font::A.cell().0;
        self.text.push_str(&format!("{name:-^columns$}\n"));
        Ok(())
    }
}

/// `n` as a number up to `max`, given as such or as an ASCII digit.
fn small(n: u8, max: u8) -> Option<u8> {
    let n = if n >= b'0' { n - b'0' } else { n };
    (n <= max).then_some(n)
}

fn font_number(n: u8) -> Font {
    if n == 0 {
        Font::A
    } else {
        Font::B
    }
}

/// Bit 0 doubles the width and bit 1 the height, in `GS v 0`, `GS /`, `FS p`.
fn scale(mode: u8) -> (usize, usize) {
    (1 + usize::from(mode & 1), 1 + usize::from(mode >> 1 & 1))
}

/// Code content for the text rendering, on one line.
fn printable(data: &[u8]) -> String {
    String::from_utf8_lossy(data)
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn draw_item(page: &mut Bitmap, item: &Item, left: usize, top: usize) {
    match &item.ink {
        Ink::Character {
            glyph,
            cell: (cell_width, cell_height),
            scale: (sx, sy),
            bold,
            underline,
            inverse,
        } => {
            for y in 0..cell_height * sy {
                let row = glyph.rows[y / sy];
                for x in 0..item.width {
                    let column = x / sx;
                    let dot = |c: usize| c < *cell_width && row & (0x8000 >> c) != 0;
                    // Bold repeats every dot one step to the right.
                    let ink = dot(column)
                        || *bold && x > 0 && dot((x - 1) / sx)
                        || y >= cell_height * sy - underline;
                    if ink != *inverse {
                        page.set(left + x, top + y);
                    }
                }
            }
        }
        Ink::Box => {
            let (w, h) = (item.width, item.height);
            for y in 1..h - 1 {
                for x in 1..w - 1 {
                    if x < 3 || y < 3 || x >= w - 3 || y >= h - 3 {
                        page.set(left + x, top + y);
                    }
                }
            }
        }
        Ink::Picture(picture) => {
            for y in 0..picture.height() {
                for x in (0..picture.width()).filter(|x| picture.is_black(*x, y)) {
                    page.set(left + x, top + y);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::{self, Rng};
    use crate::{nv_logo_define, BarcodeKind, EscPos, NvLogo};

    fn draw(data: &[u8]) -> Page {
        render(data, &Options::default()).unwrap()
    }

    fn notes(page: &Page) -> String {
        page.notes().iter().map(|n| format!("{n}\n")).collect()
    }

    /// Leftmost, rightmost, top and bottom black dot.
    fn extent(b: &Bitmap) -> (usize, usize, usize, usize) {
        let mut e = (usize::MAX, 0, usize::MAX, 0);
        for y in 0..b.height() {
            for x in (0..b.width()).filter(|x| b.is_black(*x, y)) {
                e = (e.0.min(x), e.1.max(x), e.2.min(y), e.3.max(y));
            }
        }
        e
    }

    #[test]
    fn letters_are_drawn_from_the_font() {
        let page = draw(b"A\n");
        assert_eq!(page.bitmap().height(), DEFAULT_LINE_SPACING);
        let a = glyph('A', Font::A).unwrap();
        for (y, row) in a.rows.into_iter().enumerate() {
            for x in 0..12 {
                assert_eq!(page.bitmap().is_black(x, y), row & (0x8000 >> x) != 0);
            }
        }
        assert_eq!(page.text(), "A\n");
        assert!(page.notes().is_empty());
        assert_eq!(draw(b"").bitmap().height(), 0);
    }

    #[test]
    fn size_uses_the_high_half_for_the_width() {
        let small = extent(draw(b"H\n").bitmap());
        let wide = extent(draw(b"\x1D!\x10H\n").bitmap());
        let tall = extent(draw(b"\x1D!\x01H\n").bitmap());
        assert_eq!((wide.1, wide.3), (small.1 * 2 + 1, small.3));
        assert_eq!((tall.1, tall.3), (small.1, small.3 * 2 + 1));
        assert_eq!(
            draw(b"\x1B!\x30H\n").bitmap(),
            draw(b"\x1D!\x11H\n").bitmap()
        );
        // A tall line pushes the next one down.
        assert_eq!(draw(b"\x1D!\x07H\n").bitmap().height(), 8 * 24);
    }

    #[test]
    fn text_wraps_at_the_print_area() {
        assert_eq!(
            draw(&[[b'x'; 48].as_slice(), b"\n"].concat())
                .text()
                .lines()
                .count(),
            1
        );
        let page = draw(&[[b'x'; 49].as_slice(), b"\n"].concat());
        assert_eq!(page.text(), format!("{}\nx\n", "x".repeat(48)));
        // Font B has 64 columns, a print area of 120 dots ten of font A.
        let page = draw(&[b"\x1BM\x01".as_slice(), &[b'x'; 65], b"\n"].concat());
        assert_eq!(page.text().lines().next().unwrap().len(), 64);
        let page = draw(b"\x1DW\x78\x000123456789ab\n");
        assert_eq!(page.text(), "0123456789\nab\n");
        let narrow = Options {
            width_dots: 384,
            ..Options::default()
        };
        let page = render(&[b'x'; 33], &narrow).unwrap();
        assert_eq!(page.text(), format!("{}\nx\n", "x".repeat(32)));
        assert!(notes(&page).contains("no line feed"));
    }

    #[test]
    fn alignment_moves_text_and_images() {
        let left = extent(draw(b"HH\n").bitmap());
        let center = extent(draw(b"\x1Ba\x01HH\n").bitmap());
        let right = extent(draw(b"\x1Ba2HH\n").bitmap());
        assert_eq!(center.0 - left.0, (576 - 24) / 2);
        assert_eq!(right.0 - left.0, 576 - 24);
        let image = draw(b"\x1Ba\x01\x1Dv0\x03\x01\x00\x02\x00\x80\x01");
        // Doubled in both directions: 16 dots wide, 4 high.
        assert_eq!(extent(image.bitmap()), (280, 295, 0, 3));
        assert_eq!(image.bitmap().height(), 4);
        // In the middle of a line the command does nothing.
        let page = draw(b"HH\x1Ba\x01\n");
        assert_eq!(extent(page.bitmap()), left);
        assert!(notes(&page).contains("alignment in the middle of a line"));
    }

    #[test]
    fn column_bitmaps_and_rasters_agree() {
        let mut rng = Rng::new(3);
        // 48 dots wide, 24 rows.
        let rows: Vec<u8> = (0..6 * 24).map(|_| rng.byte()).collect();
        let raster = draw(&[b"\x1Dv0\x00\x06\x00\x18\x00".as_slice(), &rows].concat());
        let mut columns = vec![0u8; 48 * 3];
        for y in 0..24 {
            for x in 0..48 {
                if rows[y * 6 + x / 8] & (0x80 >> (x % 8)) != 0 {
                    columns[x * 3 + y / 8] |= 0x80 >> (y % 8);
                }
            }
        }
        let command = [b"\x1B3\x18\x1B*\x21\x30\x00".as_slice(), &columns, b"\n"].concat();
        assert_eq!(draw(&command).bitmap(), raster.bitmap());
        // Single density doubles the columns.
        let command = [b"\x1B3\x18\x1B*\x20\x30\x00".as_slice(), &columns, b"\n"].concat();
        let page = draw(&command);
        for (x, y) in (0..96).flat_map(|x| (0..24).map(move |y| (x, y))) {
            assert_eq!(
                page.bitmap().is_black(x, y),
                raster.bitmap().is_black(x / 2, y)
            );
        }
        // Text and columns share a line.
        assert_eq!(draw(b"A\x1B*\x01\x01\x00\xFFB\n").bitmap().height(), 30);
    }

    #[test]
    fn logos_are_drawn_from_either_source() {
        let mut rng = Rng::new(4);
        let rows: Vec<u8> = (0..4 * 32).map(|_| rng.byte()).collect();
        let define = nv_logo_define(&[
            NvLogo::from_raster(4, &rows).unwrap(),
            NvLogo::from_raster(1, &[0xFF; 8]).unwrap(),
        ])
        .unwrap();
        let first = draw(&[&define[..], b"\x1Cp\x01\x00"].concat());
        let options = Options {
            logos: vec![Bitmap::new(32, rows).unwrap()],
            ..Options::default()
        };
        let second = render(b"\x1Cp\x01\x00", &options).unwrap();
        assert_eq!(first.bitmap(), second.bitmap());
        assert_eq!(second.text(), "[logo 1 32 x 32]\n");
        assert!(notes(&first).contains("replaces all logos"));
        let missing = render(b"\x1Cp\x02\x00", &options).unwrap();
        assert!(notes(&missing).contains("stored logo 2 is not known"));
    }

    #[test]
    fn codes_are_drawn_as_real_symbols() {
        let mut p = EscPos::new();
        p.qr(b"https://example.com/", 4, QrErrorCorrection::Quartile)
            .unwrap();
        let page = draw(p.as_bytes());
        let code = QrCode::new(b"https://example.com/", QrErrorCorrection::Quartile).unwrap();
        assert_eq!(page.bitmap().height(), code.size() * 4);
        for (x, y) in (0..code.size() * 4).flat_map(|x| (0..code.size() * 4).map(move |y| (x, y))) {
            assert_eq!(page.bitmap().is_black(x, y), code.is_dark(x / 4, y / 4));
        }
        assert_eq!(page.text(), "[QR code: https://example.com/]\n");

        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Ean8, b"96385074", 50, 3).unwrap();
        let page = draw(p.as_bytes());
        assert_eq!(extent(page.bitmap()), (0, 67 * 3 - 1, 0, 49));
        // With text above and below.
        let page = draw(&[b"\x1DH\x03", p.as_bytes()].concat());
        assert_eq!(page.bitmap().height(), 50 + 2 * 26);
        assert_eq!(page.text(), "[EAN-8: 96385074]\n");
    }

    #[test]
    fn codes_wider_than_the_paper_are_not_drawn() {
        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Code39, b"MUCH TOO LONG FOR THE PAPER", 80, 3)
            .unwrap();
        let page = draw(p.as_bytes());
        assert!(notes(&page).contains("the printer only feeds paper"));
        assert_eq!(page.bitmap().height(), 80);
        assert_eq!(extent(page.bitmap()).1, 0);
        let mut p = EscPos::new();
        p.qr(&[b'x'; 500], 16, QrErrorCorrection::High).unwrap();
        let page = draw(p.as_bytes());
        assert!(notes(&page).contains("QR code needs"));
        assert_eq!(page.bitmap().height(), 0);
    }

    #[test]
    fn cuts_are_marked() {
        let page = draw(b"A\n\x1DVB\x0AB\n\x1Bi");
        assert_eq!(page.cuts(), [40, 40 + 3 + 30]);
        assert_eq!(page.paper_dots(), 70);
        let lines: Vec<&str> = page.text().lines().collect();
        assert_eq!((lines[0], lines[2]), ("A", "B"));
        assert!(lines[1].contains("partial cut") && lines[1].len() == 48);
        assert!(lines[3].contains("full cut"), "{lines:?}");
    }

    #[test]
    fn text_keeps_its_columns() {
        assert_eq!(draw(b"a\tb\n").text(), "a       b\n");
        // On a tab stop, a tab goes on to the next one.
        assert_eq!(draw(b"\x1BD\x04\x08\0abcd\te\n").text(), "abcd    e\n");
        assert_eq!(
            draw(b"\x1Ba\x02total\n").text(),
            format!("{:>48}\n", "total")
        );
        assert_eq!(draw(b"\x1B$\x78\x00x\n").text(), "          x\n");
        assert_eq!(draw(b"a\n\n\nb\n").text(), "a\n\n\nb\n");
        assert_eq!(draw(b"\x1C.\x1Bt\x13\xD5 5\n").text(), "\u{20AC} 5\n");
    }

    #[test]
    fn chinese_mode_joins_two_bytes() {
        let page = draw(b"\xC4\xE3\xBA\xC3\n");
        assert_eq!(page.text(), "\u{25A1}\u{25A1}\n");
        assert_eq!(extent(page.bitmap()), (1, 46, 1, 22));
        let options = Options {
            chinese_mode: false,
            ..Options::default()
        };
        assert_eq!(render(b"\x81\n", &options).unwrap().text(), "\u{FC}\n");
    }

    #[test]
    fn what_cannot_be_shown_is_noted() {
        for (data, want) in [
            (b"lost\x1B@".as_slice(), "discards the text"),
            (b"\x1Bp\x00\x19\xFA", "cash drawer"),
            (b"\x1BL", "page mode"),
            (b"\x1B=\x00", "ignores everything"),
            (b"\x1BV\x01", "turned"),
            (b"\x1B{\x01", "upside-down"),
            (b"\x1D/\x00", "no image is loaded"),
            (b"\x1C.\x1Bt\x63\x80", "code page 99"),
            (b"\x1Fw\x00\x00", "not drawn"),
            (b"\x1Dv0", "not drawn"),
            (b"\x1Dk\x02123\x00", "cannot print this EAN-13"),
            (b"\x1DkB\x06425261", "this form of UPC-E"),
            (b"\x1DkG\x04a12b", "this form of CODABAR"),
            (b"\x1D(k\x03\x00\x31\x51\x30", "without content"),
        ] {
            let page = draw(data);
            assert!(notes(&page).contains(want), "{data:X?}: {}", notes(&page));
        }
        let many = draw(&b"\x1B4\x1B5".repeat(1000));
        assert_eq!(many.notes().len(), 1);
        assert_eq!(many.notes()[0].count, 1000);
    }

    #[test]
    fn length_and_width_are_limited() {
        let options = Options {
            max_rows: 100,
            ..Options::default()
        };
        assert!(render(b"a\nb\nc\n", &options).is_ok());
        assert_eq!(
            render(b"a\nb\nc\nd\n", &options),
            Err(RenderError::TooLong {
                offset: 7,
                max_rows: 100
            })
        );
        // The largest feeds need no memory before the check.
        assert!(render(&b"\x1Bd\xFF".repeat(100_000), &Options::default()).is_err());
        for width_dots in [0, MAX_WIDTH_DOTS + 1] {
            let options = Options {
                width_dots,
                ..Options::default()
            };
            assert_eq!(render(b"", &options), Err(RenderError::Width(width_dots)));
        }
    }

    #[test]
    fn codes_that_are_not_printed_cannot_fill_the_memory() {
        let invalid = b"\x1Dk\x00\x00";
        // A margin wider than the paper indents by the paper only.
        let page = draw(&[b"\x1DL\xFF\xFF", &invalid[..]].concat());
        let indent = " ".repeat(48);
        assert_eq!(page.text(), format!("{indent}[UPC-A: invalid data]\n"));
        assert!(!notes(&page).contains("does not name"));

        let page = draw(&invalid.repeat(MAX_LABELS + 2));
        assert_eq!(page.text().lines().count(), MAX_LABELS);
        assert_eq!(page.bitmap().height(), 0);
        let last = page.notes().last().unwrap();
        assert!(last.text.contains("does not name the rest"), "{last}");
        assert_eq!((last.offset, last.count), (MAX_LABELS * 4, 2));
    }

    #[test]
    fn random_input_never_panics() {
        let mut rng = Rng::new(0x5EED);
        for i in 0..3_000 {
            let data = fuzz::escpos(&mut rng, 200);
            let options = Options {
                width_dots: [1, 7, 100, 384, 576, 1024][rng.below(6)],
                max_rows: 3_000,
                chinese_mode: i % 2 == 0,
                logos: Vec::new(),
            };
            if let Ok(page) = render(&data, &options) {
                assert!(page.bitmap().height() <= options.max_rows);
                assert!(page.notes().len() <= MAX_NOTES);
                page.paper_dots();
            }
        }
    }
}
