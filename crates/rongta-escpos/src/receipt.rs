//! Receipts from a small text template.
//!
//! A template is plain text. Every line prints as it is, wrapped to the
//! paper, unless it starts with a directive:
//!
//! ```text
//! @# A comment, not printed
//! @center @bold @size 2x2 {shop}
//! @center {address}
//! @rule
//! @each items
//! @row {count} x {name} | {price}
//! @end
//! @rule
//! @bold @row Total | {total}
//!
//! @center @qr https://example.com/r/{number}
//! @cut
//! ```
//!
//! # Values
//!
//! `{name}` prints a value given by the caller. A name consists of letters,
//! digits, `_`, `-` and `.`. A name without a value is an error, never an
//! empty space. Values are data: directives and braces inside them print as
//! they are, and control characters other than line break and tab are
//! refused, so a value can never send a command to the printer.
//!
//! # Escapes
//!
//! | Write | to print |
//! |-------|----------|
//! | `@@` at the start of a line | `@` |
//! | `{{` and `}}` | `{` and `}` |
//! | `\|\|` in a `@row` | `\|` |
//!
//! # Styles
//!
//! `@left`, `@center`, `@right`, `@bold`, `@underline`, `@inverse`,
//! `@size WxH` (1 to 8 times the width and height), `@font a` or `b`, and
//! `@plain`, which resets all of them. Several can stand on one line. In
//! front of text or another directive they apply to that line only; alone on
//! a line they stay until changed. `@bold=off`, `@underline=off` and
//! `@inverse=off` end a style, `@underline=2` draws a thicker line.
//!
//! # Other directives
//!
//! | Directive | Meaning |
//! |-----------|---------|
//! | `@rule [C]` | a line across the paper, of `-` or the character `C` |
//! | `@row A \| B [\| C ...]` | columns; see below |
//! | `@columns W W ...` | widths for the rows that follow; `@columns auto` ends it |
//! | `@barcode KIND [height=N] [width=N] [text=none\|above\|below\|both] DATA` | a barcode; kinds are `upc-a`, `upc-e`, `ean13`, `ean8`, `code39`, `itf`, `codabar`, `code93` and `code128` |
//! | `@qr [size=N] [ec=l\|m\|q\|h] DATA` | a QR code with N dots per module |
//! | `@pdf417 DATA` | a PDF417 code |
//! | `@image NAME` | a picture from the caller |
//! | `@logo N` | the logo stored in the printer in slot N |
//! | `@feed [N\|Nmm\|Ndots]` | blank lines or blank paper |
//! | `@cut [partial\|full]` | three blank lines and a cut |
//! | `@drawer [2\|5]` | open the cash drawer on this connector pin |
//! | `@beep [N]` | beep N times, up to 9 |
//! | `@codepage auto\|NAME` | how to print characters outside ASCII |
//! | `@each LIST` ... `@end` | repeat the lines for every row of a list |
//! | `@if NAME` ... `@end` | only if the value or list is not empty |
//! | `@#` | comment |
//!
//! Without `@columns` a row of two gives the second cell the room it needs,
//! on the right, and the first the rest; with more cells the first is wide and
//! the others get a fifth of the line each, on the right. A width in
//! `@columns` is a number of characters or `*` for the remaining space, with
//! `l`, `c` or `r` for the alignment: `@columns * 5r 9r`. Text that is too
//! long for its cell wraps. A word on the right that does not fit is an error,
//! because half an amount is worse than none.
//!
//! Spaces in front of a directive are ignored, in front of text they print.
//!
//! # Printing
//!
//! [`Template::render`] returns the bytes; [`crate::render`] can show them
//! before they are sent. The commands of `@cut`, `@logo` and `@drawer` are
//! the ones the other parts of this program use. All commands are in Rongta's
//! manuals, except `@pdf417`, whose command is the common ESC/POS one. Styles,
//! sizes, barcodes, QR codes, PDF417, `@beep` and code page selection have not
//! been tested on the RP332.

use std::collections::{BTreeMap, HashSet};
use std::fmt;

use crate::bitmap::Bitmap;
use crate::codepage::{CodePage, TextEncoder};
use crate::font::Font;
use crate::symbols::{symbology, Barcode};
use crate::{qr, Align, BarcodeKind, CutMode, EscPos, Pdf417, QrErrorCorrection, ESC, GS};

/// Blocks inside blocks.
const MAX_DEPTH: usize = 8;
/// Largest template in bytes.
const MAX_TEMPLATE: usize = 1 << 20;
/// Largest receipt in bytes.
const MAX_OUTPUT: usize = 16 << 20;
/// Dots per millimetre at 203 dpi.
const DOTS_PER_MM: usize = 8;
/// Longest single feed in dots, half a metre.
const MAX_FEED_DOTS: usize = 4000;

/// A problem in a template or in the data for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError {
    /// Line of the template, counted from 1.
    pub line: usize,
    pub message: String,
}

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for TemplateError {}

/// The values for one receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Data {
    values: BTreeMap<String, String>,
    lists: BTreeMap<String, Vec<BTreeMap<String, String>>>,
}

impl Data {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the value of `{name}`.
    pub fn set(&mut self, name: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.values.insert(name.into(), value.into());
        self
    }

    /// Make a list known, so that it may be empty.
    pub fn list(&mut self, name: impl Into<String>) -> &mut Self {
        self.lists.entry(name.into()).or_default();
        self
    }

    /// Append a row to a list for `@each`.
    pub fn push<K: Into<String>, V: Into<String>>(
        &mut self,
        list: impl Into<String>,
        row: impl IntoIterator<Item = (K, V)>,
    ) -> &mut Self {
        let row = row.into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        self.lists.entry(list.into()).or_default().push(row);
        self
    }
}

/// Paper and character settings for [`Template::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// Printable width: 384 dots for 58 mm paper, 512 for 76 mm, 576 for
    /// 80 mm, all at 203 dpi.
    pub width_dots: u16,
    /// Code page for characters outside ASCII; `None` chooses one for the
    /// text. `@codepage` in the template overrides it.
    pub code_page: Option<CodePage>,
    /// Print `?` for a character the printer does not have and add a warning,
    /// instead of failing.
    pub replace_missing: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            width_dots: 576,
            code_page: None,
            replace_missing: false,
        }
    }
}

/// A finished receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    /// ESC/POS commands, from `ESC @` to `ESC @`.
    pub bytes: Vec<u8>,
    /// Whether printing it opens a cash drawer, which a caller may want to
    /// have confirmed.
    pub opens_drawer: bool,
    /// Characters printed as `?`, with [`Options::replace_missing`].
    pub warnings: Vec<TemplateError>,
}

/// A name used in a template.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Field<'a> {
    pub name: &'a str,
    /// The list whose rows can provide the value; a plain value works too.
    pub list: Option<&'a str>,
}

/// A checked template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Template {
    nodes: Vec<Node>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    line: usize,
    kind: NodeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum NodeKind {
    Print(Vec<StyleChange>, Content),
    Each(String, Vec<Node>),
    If(String, Vec<Node>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StyleChange {
    Align(Align),
    Bold(bool),
    Underline(u8),
    Inverse(bool),
    Size(u8, u8),
    Font(Font),
    Plain,
}

/// Text with placeholders.
type Pattern = Vec<Part>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Value(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    /// Only styles on this line, which stay.
    Nothing,
    Text(Pattern),
    Rule(char),
    Row(Vec<Pattern>, Option<Vec<Column>>),
    Barcode {
        kind: BarcodeKind,
        height: u8,
        width: Option<u8>,
        text: u8,
        data: Pattern,
    },
    Qr {
        size: Option<u8>,
        level: QrErrorCorrection,
        data: Pattern,
    },
    Pdf417(Pattern),
    Image(Pattern),
    Logo(u8),
    FeedLines(u8),
    FeedDots(usize),
    Cut(CutMode),
    Drawer(u8),
    Beep(u8),
    CodePage(Option<CodePage>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Column {
    /// Characters, or `None` for a share of the remaining space.
    width: Option<usize>,
    align: Align,
}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// A block that is still open.
struct Block {
    line: usize,
    /// `None` for the template itself.
    kind: Option<(BlockKind, String)>,
    nodes: Vec<Node>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockKind {
    Each,
    If,
}

/// What one line of a template is.
enum Line {
    Node(NodeKind),
    Open(BlockKind, String),
    Columns(Option<Vec<Column>>),
    End,
    Comment,
}

impl Template {
    /// Check `text` and prepare it for [`Template::render`].
    pub fn parse(text: &str) -> Result<Template, TemplateError> {
        let fail = |line, message: String| Err(TemplateError { line, message });
        if text.len() > MAX_TEMPLATE {
            return fail(1, "the template is larger than 1 MiB".into());
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut open = vec![Block {
            line: 0,
            kind: None,
            nodes: Vec::new(),
        }];
        let mut columns = None;
        for (i, raw) in text.lines().enumerate() {
            let line = i + 1;
            let parsed = parse_line(raw, columns.as_ref())
                .map_err(|message| TemplateError { line, message })?;
            let top = open.last_mut().expect("the template block stays open");
            match parsed {
                Line::Comment => {}
                Line::Columns(new) => columns = new,
                Line::Node(kind) => top.nodes.push(Node { line, kind }),
                Line::Open(kind, name) => {
                    if open.len() > MAX_DEPTH {
                        return fail(line, format!("more than {MAX_DEPTH} blocks in each other"));
                    }
                    let each = |b: &Block| matches!(b.kind, Some((BlockKind::Each, _)));
                    if kind == BlockKind::Each && open.iter().any(each) {
                        return fail(line, "@each cannot stand inside another @each".into());
                    }
                    open.push(Block {
                        line,
                        kind: Some((kind, name)),
                        nodes: Vec::new(),
                    });
                }
                Line::End => {
                    let block = open.pop().expect("the template block stays open");
                    let (Some((kind, name)), Some(parent)) = (block.kind, open.last_mut()) else {
                        return fail(line, "@end without @each or @if".into());
                    };
                    parent.nodes.push(Node {
                        line: block.line,
                        kind: match kind {
                            BlockKind::Each => NodeKind::Each(name, block.nodes),
                            BlockKind::If => NodeKind::If(name, block.nodes),
                        },
                    });
                }
            }
        }
        let block = open.pop().expect("the template block stays open");
        if block.kind.is_some() {
            return fail(block.line, "this block has no @end".into());
        }
        Ok(Template { nodes: block.nodes })
    }

    /// All names the template uses, in the order of their first use: for a
    /// form, or to check a file with values. Lists are not in it, see
    /// [`Template::lists`].
    pub fn fields(&self) -> Vec<Field<'_>> {
        fn walk<'a>(nodes: &'a [Node], list: Option<&'a str>, out: &mut Vec<Field<'a>>) {
            for node in nodes {
                match &node.kind {
                    NodeKind::Print(_, content) => {
                        for part in content.patterns().into_iter().flatten() {
                            if let Part::Value(name) = part {
                                out.push(Field { name, list });
                            }
                        }
                    }
                    NodeKind::Each(name, body) => walk(body, Some(name), out),
                    NodeKind::If(name, body) => {
                        out.push(Field { name, list });
                        walk(body, list, out);
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.nodes, None, &mut out);
        // `@if items` around `@each items` asks about the list.
        let lists: HashSet<_> = self.lists().into_iter().collect();
        let mut seen = HashSet::new();
        out.retain(|f| !lists.contains(&f.name) && seen.insert(*f));
        out
    }

    /// The lists the template repeats lines for.
    pub fn lists(&self) -> Vec<&str> {
        fn walk<'a>(nodes: &'a [Node], out: &mut Vec<&'a str>) {
            for node in nodes {
                match &node.kind {
                    NodeKind::Each(name, _) => out.push(name),
                    NodeKind::If(_, body) => walk(body, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.nodes, &mut out);
        let mut seen = HashSet::new();
        out.retain(|name| seen.insert(*name));
        out
    }

    /// Fill in `data` and return the bytes for the printer.
    ///
    /// `image` provides the pictures: it gets the name after `@image` and the
    /// width of the paper in dots, and returns a picture that is not wider.
    /// This crate opens no files itself, and the name may come from the data,
    /// so the caller has to decide which names are allowed.
    ///
    /// ```
    /// use rongta_escpos::receipt::{Data, Options, Template};
    /// let template = Template::parse(
    ///     "@center @bold {shop}\n@each items\n@row {name} | {price}\n@end\n@cut",
    /// )?;
    /// let mut data = Data::new();
    /// data.set("shop", "Corner Bakery")
    ///     .push("items", [("name", "Bread"), ("price", "3.20")])
    ///     .push("items", [("name", "Coffee"), ("price", "2.50")]);
    /// let mut no_images = |_: &str, _| Err("there are no pictures here".to_string());
    /// let receipt = template.render(&data, &Options::default(), &mut no_images)?;
    /// assert!(!receipt.opens_drawer);
    /// # Ok::<(), rongta_escpos::receipt::TemplateError>(())
    /// ```
    pub fn render(
        &self,
        data: &Data,
        options: &Options,
        image: &mut dyn FnMut(&str, u16) -> Result<Bitmap, String>,
    ) -> Result<Receipt, TemplateError> {
        let mut writer = Writer::new(options, image);
        writer.nodes(&self.nodes, &Scope { data, row: None })?;
        writer.out.init();
        Ok(Receipt {
            bytes: writer.out.into_bytes(),
            opens_drawer: writer.opens_drawer,
            warnings: writer.warnings,
        })
    }
}

impl Content {
    fn patterns(&self) -> Vec<&Pattern> {
        match self {
            Content::Text(p)
            | Content::Image(p)
            | Content::Pdf417(p)
            | Content::Barcode { data: p, .. }
            | Content::Qr { data: p, .. } => vec![p],
            Content::Row(cells, _) => cells.iter().collect(),
            _ => Vec::new(),
        }
    }
}

fn parse_line(raw: &str, columns: Option<&Vec<Column>>) -> Result<Line, String> {
    if let Some(c) = raw.chars().find(|c| c.is_control() && *c != '\t') {
        return Err(format!(
            "control character U+{:04X} in the template",
            u32::from(c)
        ));
    }
    let print = |styles, content| Ok(Line::Node(NodeKind::Print(styles, content)));
    let mut styles = Vec::new();
    let mut rest = raw;
    loop {
        let trimmed = rest.trim_start();
        if !trimmed.starts_with('@') {
            // Nothing after the styles: they stay. An empty line prints.
            if trimmed.is_empty() && !styles.is_empty() {
                return print(styles, Content::Nothing);
            }
            return print(styles, Content::Text(parse_pattern(rest)?));
        }
        if trimmed.starts_with("@@") {
            let indent = &rest[..rest.len() - trimmed.len()];
            let mut text = parse_pattern(&trimmed[1..])?;
            text.insert(0, Part::Text(indent.to_string()));
            return print(styles, Content::Text(text));
        }
        if trimmed.starts_with("@#") {
            if styles.is_empty() {
                return Ok(Line::Comment);
            }
            return print(styles, Content::Nothing);
        }
        let (word, after) = split_word(&trimmed[1..]);
        let (name, value) = match word.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (word, None),
        };
        let name = name.to_ascii_lowercase();
        if let Some((change, after)) = parse_style(&name, value, after)? {
            styles.push(change);
            rest = after;
            continue;
        }
        if value.is_some() {
            return Err(format!("@{name} is not a style, so it cannot have ="));
        }
        let args = after.trim();
        let content = match name.as_str() {
            "each" | "if" | "end" | "columns" if !styles.is_empty() => {
                return Err(format!("@{name} must stand alone on its line"));
            }
            "each" => return Ok(Line::Open(BlockKind::Each, parse_name(args)?)),
            "if" => return Ok(Line::Open(BlockKind::If, parse_name(args)?)),
            "end" => {
                no_more(&name, args)?;
                return Ok(Line::End);
            }
            "columns" => return Ok(Line::Columns(parse_columns(args)?)),
            _ => parse_content(&name, args, columns)?,
        };
        return print(styles, content);
    }
}

/// The first word and the text after the one space that ends it.
fn split_word(text: &str) -> (&str, &str) {
    match text.find([' ', '\t']) {
        Some(i) => (&text[..i], &text[i + 1..]),
        None => (text, ""),
    }
}

fn no_more(name: &str, args: &str) -> Result<(), String> {
    if args.is_empty() {
        Ok(())
    } else {
        Err(format!("unexpected text after @{name}: {args}"))
    }
}

/// A style directive and the text after it, or `None` for another directive.
fn parse_style<'a>(
    name: &str,
    value: Option<&str>,
    after: &'a str,
) -> Result<Option<(StyleChange, &'a str)>, String> {
    let switch = || match value.map(str::to_ascii_lowercase).as_deref() {
        None => {
            // Without this check "@bold off" would print "off" in bold.
            let text = after.trim().to_ascii_lowercase();
            if text == "on" || text == "off" {
                return Err(format!("write @{name}={text}"));
            }
            Ok(true)
        }
        Some("on") => Ok(true),
        Some("off") => Ok(false),
        Some(other) => Err(format!("@{name}={other}: use on or off")),
    };
    let plain = |change| match value {
        None => Ok(Some((change, after))),
        Some(_) => Err(format!("@{name} has no value")),
    };
    // The value stands after = or is the next word.
    let argument = || match value {
        Some(value) => (value, after),
        None => split_word(after.trim_start()),
    };
    Ok(Some(match name {
        "left" => return plain(StyleChange::Align(Align::Left)),
        "center" | "centre" => return plain(StyleChange::Align(Align::Center)),
        "right" => return plain(StyleChange::Align(Align::Right)),
        "plain" => return plain(StyleChange::Plain),
        "bold" => (StyleChange::Bold(switch()?), after),
        "inverse" => (StyleChange::Inverse(switch()?), after),
        "underline" => match value {
            Some("1") => (StyleChange::Underline(1), after),
            Some("2") => (StyleChange::Underline(2), after),
            _ => (StyleChange::Underline(switch()?.into()), after),
        },
        "size" => {
            let (size, after) = argument();
            let number = |text: &str| text.parse().ok().filter(|n| (1..=8).contains(n));
            let (width, height) = size
                .split_once(['x', 'X'])
                .and_then(|(w, h)| Some((number(w)?, number(h)?)))
                .ok_or_else(|| {
                    format!("@size needs width x height from 1x1 to 8x8, not \"{size}\"")
                })?;
            (StyleChange::Size(width, height), after)
        }
        "font" => {
            let (font, after) = argument();
            let font = match font {
                "a" | "A" => Font::A,
                "b" | "B" => Font::B,
                _ => return Err(format!("@font needs a or b, not \"{font}\"")),
            };
            (StyleChange::Font(font), after)
        }
        _ => return Ok(None),
    }))
}

/// The directives that print something or act on the printer.
///
/// To add one, for example `@pdf417`, parse its arguments here into a new
/// `Content`, list its pattern in `Content::patterns` and write the command
/// in `Writer::content`.
fn parse_content(name: &str, args: &str, columns: Option<&Vec<Column>>) -> Result<Content, String> {
    let required = |what: &str| {
        if args.is_empty() {
            Err(format!("@{name} needs {what}"))
        } else {
            Ok(())
        }
    };
    let number = |text: &str, max: u8| {
        text.parse::<u8>()
            .ok()
            .filter(|n| (1..=max).contains(n))
            .ok_or_else(|| format!("@{name} needs a number from 1 to {max}, not \"{text}\""))
    };
    Ok(match name {
        "rule" => {
            let mut chars = args.chars();
            let rule = Content::Rule(chars.next().unwrap_or('-'));
            if chars.next().is_some() {
                return Err("@rule takes one character".into());
            }
            rule
        }
        "row" => {
            let cells = split_cells(args)
                .iter()
                .map(|cell| parse_pattern(cell.trim()))
                .collect::<Result<Vec<_>, _>>()?;
            match columns {
                Some(c) if c.len() != cells.len() => {
                    return Err(format!(
                        "this row has {} cells, @columns has {} widths",
                        cells.len(),
                        c.len()
                    ));
                }
                None if cells.len() < 2 => {
                    return Err("@row needs at least two cells with | between them".into());
                }
                _ => {}
            }
            Content::Row(cells, columns.cloned())
        }
        "barcode" => {
            required("a kind and data")?;
            let (kind, mut data) = split_word(args);
            let kind = barcode_kind(kind)?;
            let (mut height, mut width, mut text) = (80, None, 2);
            while let Some((key, value, rest)) = option(data, &["height", "width", "text"]) {
                match key {
                    "height" => height = number(value, 255)?,
                    "width" => match value.parse() {
                        Ok(n @ 2..=6) => width = Some(n),
                        _ => return Err(format!("the bar width must be 2 to 6, not \"{value}\"")),
                    },
                    _ => {
                        text = match value {
                            "none" => 0,
                            "above" => 1,
                            "below" => 2,
                            "both" => 3,
                            _ => {
                                return Err(format!(
                                    "text= must be none, above, below or both, not \"{value}\""
                                ))
                            }
                        }
                    }
                }
                data = rest;
            }
            if data.trim().is_empty() {
                return Err("@barcode has no data".into());
            }
            Content::Barcode {
                kind,
                height,
                width,
                text,
                data: parse_pattern(data.trim())?,
            }
        }
        "qr" => {
            let (mut size, mut level, mut data) = (None, QrErrorCorrection::Medium, args);
            while let Some((key, value, rest)) = option(data, &["size", "ec"]) {
                if key == "size" {
                    size = Some(number(value, 16)?);
                } else {
                    level = match value.to_ascii_lowercase().as_str() {
                        "l" => QrErrorCorrection::Low,
                        "m" => QrErrorCorrection::Medium,
                        "q" => QrErrorCorrection::Quartile,
                        "h" => QrErrorCorrection::High,
                        _ => return Err(format!("ec= must be l, m, q or h, not \"{value}\"")),
                    };
                }
                data = rest;
            }
            if data.trim().is_empty() {
                return Err("@qr has no data".into());
            }
            Content::Qr {
                size,
                level,
                data: parse_pattern(data.trim())?,
            }
        }
        "pdf417" => {
            required("data")?;
            Content::Pdf417(parse_pattern(args)?)
        }
        "image" => {
            required("a name")?;
            Content::Image(parse_pattern(args)?)
        }
        "logo" => {
            required("the number of a slot")?;
            Content::Logo(number(args, 255)?)
        }
        "feed" => parse_feed(args)?,
        "cut" => Content::Cut(match args {
            "" | "partial" => CutMode::Partial,
            "full" => CutMode::Full,
            _ => return Err(format!("@cut takes partial or full, not \"{args}\"")),
        }),
        "drawer" => Content::Drawer(match args {
            "" | "2" => 2,
            "5" => 5,
            _ => return Err(format!("@drawer takes pin 2 or 5, not \"{args}\"")),
        }),
        "beep" => Content::Beep(if args.is_empty() { 1 } else { number(args, 9)? }),
        "codepage" => {
            required("auto or the name of a code page")?;
            Content::CodePage(if args.eq_ignore_ascii_case("auto") {
                None
            } else {
                Some(
                    CodePage::from_name(args)
                        .ok_or_else(|| format!("unknown code page \"{args}\""))?,
                )
            })
        }
        "" => return Err("a line that starts with @ needs @@ to print it".into()),
        _ => {
            return Err(format!(
                "unknown directive @{name}; write @@ to print a line that starts with @"
            ))
        }
    })
}

fn parse_feed(args: &str) -> Result<Content, String> {
    let split = args
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(args.len());
    let (number, unit) = args.split_at(split);
    let error = || {
        format!(
            "@feed takes 1 to 255 lines, or up to {}mm or {MAX_FEED_DOTS}dots, not \"{args}\"",
            MAX_FEED_DOTS / DOTS_PER_MM
        )
    };
    if args.is_empty() {
        return Ok(Content::FeedLines(1));
    }
    let number: usize = number.parse().map_err(|_| error())?;
    let dots = match unit.trim() {
        "" => {
            return match u8::try_from(number) {
                Ok(n @ 1..) => Ok(Content::FeedLines(n)),
                _ => Err(error()),
            }
        }
        "mm" => number.saturating_mul(DOTS_PER_MM),
        "dots" => number,
        _ => return Err(error()),
    };
    if !(1..=MAX_FEED_DOTS).contains(&dots) {
        return Err(error());
    }
    Ok(Content::FeedDots(dots))
}

/// A leading `key=value` with one of `keys`, and the text after it.
fn option<'a>(text: &'a str, keys: &[&'static str]) -> Option<(&'static str, &'a str, &'a str)> {
    let (word, rest) = split_word(text.trim_start());
    let (key, value) = word.split_once('=')?;
    let key = keys.iter().find(|k| **k == key)?;
    Some((key, value, rest))
}

fn barcode_kind(name: &str) -> Result<BarcodeKind, String> {
    let plain: String = name
        .chars()
        .filter(|c| *c != '-' && *c != '_')
        .collect::<String>()
        .to_ascii_lowercase();
    Ok(match plain.as_str() {
        "upca" => BarcodeKind::UpcA,
        "upce" => BarcodeKind::UpcE,
        "ean13" => BarcodeKind::Ean13,
        "ean8" => BarcodeKind::Ean8,
        "code39" => BarcodeKind::Code39,
        "itf" => BarcodeKind::Itf,
        "codabar" => BarcodeKind::Codabar,
        "code93" => BarcodeKind::Code93,
        "code128" => BarcodeKind::Code128,
        _ => {
            return Err(format!(
                "unknown barcode kind \"{name}\"; use upc-a, upc-e, ean13, ean8, code39, itf, \
                 codabar, code93 or code128"
            ))
        }
    })
}

/// The cells of a row. `||` is a literal bar.
fn split_cells(text: &str) -> Vec<String> {
    let mut cells = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '|' || chars.next_if_eq(&'|').is_some() {
            cells.last_mut().expect("there is a first cell").push(c);
        } else {
            cells.push(String::new());
        }
    }
    cells
}

fn parse_columns(args: &str) -> Result<Option<Vec<Column>>, String> {
    if args.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let columns = args
        .split_whitespace()
        .map(|word| {
            let (width, align) = match word.as_bytes().last() {
                Some(b'l') => (&word[..word.len() - 1], Align::Left),
                Some(b'c') => (&word[..word.len() - 1], Align::Center),
                Some(b'r') => (&word[..word.len() - 1], Align::Right),
                _ => (word, Align::Left),
            };
            let width = match width {
                "*" => None,
                n => Some(n.parse::<u8>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("\"{word}\" is not a column width such as 8, 8r, * or *c")
                })?),
            };
            Ok(Column {
                width: width.map(usize::from),
                align,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !(2..=8).contains(&columns.len()) {
        return Err("@columns needs 2 to 8 widths, or auto".into());
    }
    Ok(Some(columns))
}

fn parse_name(text: &str) -> Result<String, String> {
    let valid = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    if text.is_empty() {
        Err("a name is missing".into())
    } else if text.chars().all(valid) {
        Ok(text.to_string())
    } else {
        Err(format!(
            "\"{text}\" is not a name; names have letters, digits, _, - and ."
        ))
    }
}

fn parse_pattern(text: &str) -> Result<Pattern, String> {
    let mut parts = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(['{', '}']) {
        plain.push_str(&rest[..i]);
        let brace = &rest[i..=i];
        rest = &rest[i + 1..];
        if let Some(after) = rest.strip_prefix(brace) {
            plain.push_str(brace);
            rest = after;
        } else if brace == "}" {
            return Err("a single }; write }} to print it".into());
        } else {
            let end = rest
                .find('}')
                .ok_or("a { without }; write {{ to print it")?;
            let name = parse_name(rest[..end].trim())
                .map_err(|e| format!("{e}; write {{{{ to print a brace"))?;
            if !plain.is_empty() {
                parts.push(Part::Text(std::mem::take(&mut plain)));
            }
            parts.push(Part::Value(name));
            rest = &rest[end + 1..];
        }
    }
    plain.push_str(rest);
    if !plain.is_empty() {
        parts.push(Part::Text(plain));
    }
    Ok(parts)
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

/// Where values are looked up.
struct Scope<'a> {
    data: &'a Data,
    row: Option<&'a BTreeMap<String, String>>,
}

impl Scope<'_> {
    fn value(&self, name: &str) -> Result<&str, String> {
        let value = self.row.and_then(|row| row.get(name));
        if let Some(value) = value.or_else(|| self.data.values.get(name)) {
            return Ok(value);
        }
        Err(if self.data.lists.contains_key(name) {
            format!("{name} is a list; print its rows with @each {name}")
        } else {
            format!("there is no value for {{{name}}}")
        })
    }

    fn expand(&self, pattern: &Pattern) -> Result<String, String> {
        Ok(self.expand_exact(pattern)?.replace("\r\n", "\n"))
    }

    /// Without a change to line breaks, which matter in a vCard.
    fn expand_exact(&self, pattern: &Pattern) -> Result<String, String> {
        let mut out = String::new();
        for part in pattern {
            match part {
                // Only template text can have tabs here.
                Part::Text(text) => out.push_str(text),
                Part::Value(name) => {
                    let value = self.value(name)?;
                    let bad = |c: &char| c.is_control() && !matches!(c, '\n' | '\t');
                    if let Some(c) = value.replace("\r\n", "\n").chars().find(bad) {
                        return Err(format!(
                            "the value of {{{name}}} has the control character U+{:04X}",
                            u32::from(c)
                        ));
                    }
                    out.push_str(value);
                }
            }
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Style {
    align: Align,
    bold: bool,
    underline: u8,
    inverse: bool,
    size: (u8, u8),
    font: Font,
}

impl Style {
    /// The state after `ESC @`.
    const PLAIN: Style = Style {
        align: Align::Left,
        bold: false,
        underline: 0,
        inverse: false,
        size: (1, 1),
        font: Font::A,
    };

    fn change(&mut self, change: StyleChange) {
        match change {
            StyleChange::Align(align) => self.align = align,
            StyleChange::Bold(on) => self.bold = on,
            StyleChange::Underline(n) => self.underline = n,
            StyleChange::Inverse(on) => self.inverse = on,
            StyleChange::Size(width, height) => self.size = (width, height),
            StyleChange::Font(font) => self.font = font,
            StyleChange::Plain => *self = Style::PLAIN,
        }
    }
}

struct Writer<'a> {
    options: &'a Options,
    image: &'a mut dyn FnMut(&str, u16) -> Result<Bitmap, String>,
    out: EscPos,
    encoder: TextEncoder,
    /// The style of the lines that follow.
    style: Style,
    /// The style the printer has been told.
    sent: Style,
    /// Template line being written.
    line: usize,
    opens_drawer: bool,
    warnings: Vec<TemplateError>,
}

impl<'a> Writer<'a> {
    fn new(
        options: &'a Options,
        image: &'a mut dyn FnMut(&str, u16) -> Result<Bitmap, String>,
    ) -> Self {
        let mut out = EscPos::new();
        out.init();
        // Print area, so that centring also works for paper that is narrower
        // than the printer.
        let [low, high] = options.width_dots.to_le_bytes();
        out.raw(&[GS, b'W', low, high]);
        Writer {
            options,
            image,
            out,
            encoder: encoder(options.code_page),
            style: Style::PLAIN,
            sent: Style::PLAIN,
            line: 0,
            opens_drawer: false,
            warnings: Vec::new(),
        }
    }

    fn nodes(&mut self, nodes: &[Node], scope: &Scope<'_>) -> Result<(), TemplateError> {
        for node in nodes {
            self.line = node.line;
            let at = |message| TemplateError {
                line: node.line,
                message,
            };
            match &node.kind {
                NodeKind::Print(styles, content) => {
                    let before = self.style;
                    for change in styles {
                        self.style.change(*change);
                    }
                    self.content(content, scope).map_err(at)?;
                    if *content != Content::Nothing {
                        self.style = before;
                    }
                    if self.out.len() > MAX_OUTPUT {
                        return Err(at("the receipt is larger than 16 MiB".into()));
                    }
                }
                NodeKind::Each(list, body) => {
                    let rows = scope
                        .data
                        .lists
                        .get(list)
                        .ok_or_else(|| at(format!("there is no list {list}")))?;
                    for (i, row) in rows.iter().enumerate() {
                        let scope = Scope {
                            data: scope.data,
                            row: Some(row),
                        };
                        self.nodes(body, &scope).map_err(|mut e| {
                            e.message = format!("{list}, row {}: {}", i + 1, e.message);
                            e
                        })?;
                    }
                }
                NodeKind::If(name, body) => {
                    let list = scope.data.lists.get(name);
                    let filled = match (scope.value(name), list) {
                        (Ok(value), _) => !value.trim().is_empty(),
                        (Err(_), Some(rows)) => !rows.is_empty(),
                        (Err(message), None) => return Err(at(message)),
                    };
                    if filled {
                        self.nodes(body, scope)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Tell the printer the style, if it changed.
    fn send_style(&mut self, style: Style) {
        let old = self.sent;
        let out = &mut self.out;
        if style.align != old.align {
            out.align(style.align);
        }
        if style.font != old.font {
            out.font(match style.font {
                Font::A => 0,
                Font::B => 1,
            });
        }
        if style.size != old.size {
            // The high half of the byte is the width.
            let (width, height) = style.size;
            out.raw(&[GS, b'!', (width - 1) << 4 | (height - 1)]);
        }
        if style.bold != old.bold {
            out.bold(style.bold);
        }
        if style.underline != old.underline {
            out.underline(style.underline);
        }
        if style.inverse != old.inverse {
            out.inverse(style.inverse);
        }
        self.sent = style;
    }

    /// Characters on one line in the current font and size.
    fn columns(&self) -> Result<usize, String> {
        let cell = self.style.font.cell().0 * usize::from(self.style.size.0);
        match usize::from(self.options.width_dots) / cell {
            0 => Err("the characters are wider than the paper".into()),
            n => Ok(n),
        }
    }

    fn print_line(&mut self, text: &str) -> Result<(), String> {
        let mut bytes = Vec::with_capacity(text.len() + 1);
        let missing = self.encoder.push(&mut bytes, text);
        bytes.push(b'\n');
        self.out.raw(&bytes);
        if missing.is_empty() {
            return Ok(());
        }
        let list: Vec<String> = missing
            .iter()
            .map(|c| format!("{c} (U+{:04X})", u32::from(*c)))
            .collect();
        let message = format!("the printer has no character for {}", list.join(", "));
        if !self.options.replace_missing {
            return Err(message);
        }
        let warning = TemplateError {
            line: self.line,
            message,
        };
        if !self.warnings.contains(&warning) {
            self.warnings.push(warning);
        }
        Ok(())
    }

    fn content(&mut self, content: &Content, scope: &Scope<'_>) -> Result<(), String> {
        let paper = usize::from(self.options.width_dots);
        match content {
            Content::Nothing => {}
            Content::Text(pattern) => {
                let columns = self.columns()?;
                let text = scope.expand(pattern)?;
                self.send_style(self.style);
                for line in text.split('\n') {
                    for line in wrap(line, columns) {
                        self.print_line(&line)?;
                    }
                }
            }
            Content::Rule(c) => {
                let columns = self.columns()?;
                self.send_style(self.style);
                self.print_line(&c.to_string().repeat(columns))?;
            }
            Content::Row(cells, layout) => {
                let cells = cells
                    .iter()
                    .map(|cell| scope.expand(cell))
                    .collect::<Result<Vec<_>, _>>()?;
                let lines = table_row(&cells, layout.as_deref(), self.columns()?)?;
                // The lines are as wide as the paper already.
                self.send_style(Style {
                    align: Align::Left,
                    ..self.style
                });
                for line in lines {
                    self.print_line(&line)?;
                }
            }
            Content::Barcode {
                kind,
                height,
                width,
                text,
                data,
            } => {
                let data = scope.expand(data)?;
                self.barcode(*kind, *height, *width, *text, data.trim())?;
            }
            Content::Qr { size, level, data } => {
                let data = scope.expand_exact(data)?;
                let data = data.trim().as_bytes();
                // The size it has at most, so that it fits in any case.
                let modules = qr::max_modules(data, *level).map_err(|e| format!("@qr: {e}"))?;
                // Below 3 dots per module phones have trouble.
                let fitting = (paper / modules).min(6);
                let size = match size {
                    Some(n) if usize::from(*n) * modules <= paper => *n,
                    None if fitting >= 2 => fitting as u8,
                    _ => {
                        let dots = usize::from(size.unwrap_or(2)) * modules;
                        return Err(format!(
                            "the QR code needs up to {dots} dots, the paper has {paper}"
                        ));
                    }
                };
                self.send_style(self.style);
                self.out
                    .qr(data, size, *level)
                    .map_err(|e| format!("@qr: {e}"))?;
            }
            Content::Pdf417(data) => {
                let data = scope.expand_exact(data)?;
                self.send_style(self.style);
                self.out
                    .pdf417(data.trim().as_bytes(), &Pdf417::default())
                    .map_err(|e| format!("@pdf417: {e}"))?;
            }
            Content::Image(name) => {
                let name = scope.expand(name)?;
                let picture = (self.image)(name.trim(), self.options.width_dots)
                    .map_err(|e| format!("image {name}: {e}"))?;
                if picture.width() > paper {
                    return Err(format!(
                        "image {name} is {} dots wide, the paper has {paper}",
                        picture.width()
                    ));
                }
                let width = u16::try_from(picture.stride()).unwrap_or(u16::MAX);
                self.send_style(self.style);
                self.out
                    .raster_image(width, picture.data())
                    .map_err(|e| format!("image {name}: {e}"))?;
            }
            Content::Logo(slot) => {
                self.send_style(self.style);
                self.out.nv_image(*slot, 0).map_err(|e| e.to_string())?;
            }
            Content::FeedLines(n) => {
                self.out.raw(&[ESC, b'd', *n]);
            }
            Content::FeedDots(dots) => {
                let mut left = *dots;
                while left > 0 {
                    let step = left.min(255);
                    self.out.raw(&[ESC, b'J', step as u8]);
                    left -= step;
                }
            }
            Content::Cut(mode) => {
                // As the other receipts of this program end.
                self.out.feed(3).feed_and_cut(*mode, 0);
            }
            Content::Drawer(pin) => {
                // The pulse of the driver: 50 ms on, 510 ms off.
                self.out.kick_drawer(*pin, 25, 255);
                self.opens_drawer = true;
            }
            Content::Beep(times) => {
                // Two units of about 50 ms each.
                self.out.buzzer(*times, 2);
            }
            Content::CodePage(page) => self.encoder = encoder(*page),
        }
        Ok(())
    }

    fn barcode(
        &mut self,
        kind: BarcodeKind,
        height: u8,
        width: Option<u8>,
        text: u8,
        content: &str,
    ) -> Result<(), String> {
        if content.is_empty() {
            return Err("@barcode has no data".into());
        }
        let symbology = symbology(kind);
        let data = match kind {
            BarcodeKind::Code128 => code128(content)?,
            _ => content.as_bytes().to_vec(),
        };
        let paper = usize::from(self.options.width_dots);
        let mut code = None;
        // Without a width, bars of 3 dots, or of 2 if those do not fit.
        for module in width.map_or(vec![3, 2], |w| vec![w]) {
            let candidate = Barcode::from_command(symbology, &data, module)
                .map_err(|e| format!("@barcode: \"{content}\": {e}"))?;
            let fits = candidate.width_dots() as usize <= paper;
            code = Some((candidate, module));
            if fits {
                break;
            }
        }
        let (code, module) = code.expect("at least one width was tried");
        if code.width_dots() as usize > paper {
            return Err(format!(
                "the barcode needs {} dots, the paper has {paper}",
                code.width_dots()
            ));
        }
        let len =
            u8::try_from(code.data().len()).map_err(|_| "@barcode: too much data".to_string())?;
        self.send_style(self.style);
        self.out
            .raw(&[GS, b'H', text, GS, b'f', 0])
            .raw(&[GS, b'h', height, GS, b'w', module])
            .raw(&[GS, b'k', 65 + symbology, len])
            .raw(code.data());
        Ok(())
    }
}

fn encoder(page: Option<CodePage>) -> TextEncoder {
    page.map_or_else(|| TextEncoder::new(None), TextEncoder::fixed)
}

/// Data for `GS k` in the code sets B and C. Set C holds two digits in one
/// character, which makes long numbers half as wide.
fn code128(text: &str) -> Result<Vec<u8>, String> {
    if let Some(c) = text.chars().find(|c| !(' '..='~').contains(c)) {
        return Err(format!("@barcode: code128 cannot hold {c:?}"));
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() + 8);
    let mut set = 0;
    let mut select = |out: &mut Vec<u8>, new: u8| {
        if set != new {
            out.extend([b'{', new]);
            set = new;
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        let digits = bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
        let at_edge = i == 0 || i + digits == bytes.len();
        if digits >= 6 || digits >= 4 && at_edge {
            if digits % 2 == 1 {
                select(&mut out, b'B');
                out.push(bytes[i]);
                i += 1;
            }
            select(&mut out, b'C');
            for pair in bytes[i..i + digits / 2 * 2].as_chunks::<2>().0 {
                out.push((pair[0] - b'0') * 10 + (pair[1] - b'0'));
            }
            i += digits / 2 * 2;
        } else {
            select(&mut out, b'B');
            for b in &bytes[i..i + digits.max(1)] {
                // The brace starts a code set selection.
                out.extend(std::iter::repeat_n(*b, if *b == b'{' { 2 } else { 1 }));
            }
            i += digits.max(1);
        }
    }
    Ok(out)
}

/// Break one line at spaces so that no piece has more than `width`
/// characters. Longer words are split. Tabs count as one space. Spaces at the
/// end stay if there is room, since they show when inverse or underlined.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut chars: Vec<char> = text
        .chars()
        .map(|c| if c == '\t' { ' ' } else { c })
        .collect();
    while chars.len() > width && chars.last() == Some(&' ') {
        chars.pop();
    }
    let mut lines = Vec::new();
    let mut rest = &chars[..];
    while rest.len() > width {
        // Spaces at the start are an indentation, not a place to break.
        let indent = rest[..=width].iter().take_while(|c| **c == ' ').count();
        let space = (indent..=width).rev().find(|i| rest[*i] == ' ');
        let (line, next) = match space {
            Some(i) => rest.split_at(i),
            None => rest.split_at(width),
        };
        let line: String = line.iter().collect();
        lines.push(line.trim_end().to_string());
        let skip = match space {
            Some(_) => next.iter().take_while(|c| **c == ' ').count(),
            None => 0,
        };
        rest = &next[skip..];
    }
    lines.push(rest.iter().collect());
    lines
}

/// Lay out the cells of a row. Every line of the result has `columns`
/// characters.
fn table_row(
    cells: &[String],
    layout: Option<&[Column]>,
    columns: usize,
) -> Result<Vec<String>, String> {
    let gaps = cells.len() - 1;
    let too_narrow =
        |need: usize| format!("the columns need {need} characters, the line has {columns}");
    let widths: Vec<(usize, Align)> = match layout {
        Some(layout) => {
            let fixed: usize = layout.iter().filter_map(|c| c.width).sum::<usize>() + gaps;
            let shares = layout.iter().filter(|c| c.width.is_none()).count();
            if fixed + shares > columns {
                return Err(too_narrow(fixed + shares));
            }
            let (share, mut extra) = match shares {
                0 => (0, 0),
                n => ((columns - fixed) / n, (columns - fixed) % n),
            };
            layout
                .iter()
                .map(|c| {
                    let width = c.width.unwrap_or_else(|| {
                        let one = usize::from(extra > 0);
                        extra -= one;
                        share + one
                    });
                    (width, c.align)
                })
                .collect()
        }
        None => {
            let side = if cells.len() == 2 {
                let longest = cells[1].split('\n').map(|l| l.trim().chars().count()).max();
                longest
                    .unwrap_or(0)
                    .clamp(1, (columns * 2 / 3).min(columns.saturating_sub(2)).max(1))
            } else {
                (columns / 5).max(8)
            };
            let need = side * gaps + gaps + 1;
            if need > columns {
                return Err(too_narrow(need));
            }
            std::iter::once((columns - (side + 1) * gaps, Align::Left))
                .chain(std::iter::repeat_n((side, Align::Right), gaps))
                .collect()
        }
    };
    let mut wrapped = Vec::with_capacity(cells.len());
    for (cell, (width, align)) in cells.iter().zip(&widths) {
        // Only where `wrap` breaks: the no-break space in 1 234,50 does not
        // end a word.
        let long = cell
            .split([' ', '\t', '\n'])
            .find(|w| w.chars().count() > *width);
        if let (Some(word), Align::Right) = (long, align) {
            return Err(format!(
                "\"{word}\" does not fit in a column of {width} characters"
            ));
        }
        let lines: Vec<String> = cell
            .split('\n')
            .flat_map(|line| wrap(line.trim(), *width))
            .collect();
        wrapped.push(lines);
    }
    let height = wrapped.iter().map(Vec::len).max().unwrap_or(0);
    Ok((0..height)
        .map(|i| {
            let mut line = String::with_capacity(columns);
            for (c, (cell, (width, align))) in wrapped.iter().zip(&widths).enumerate() {
                if c > 0 {
                    line.push(' ');
                }
                let text = cell.get(i).map_or("", String::as_str);
                let free = width - text.chars().count();
                let before = match align {
                    Align::Left => 0,
                    Align::Center => free / 2,
                    Align::Right => free,
                };
                line.extend(std::iter::repeat_n(' ', before));
                line.push_str(text);
                line.extend(std::iter::repeat_n(' ', free - before));
            }
            let used = line.chars().count();
            line.extend(std::iter::repeat_n(' ', columns.saturating_sub(used)));
            line
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{decode, Kind};
    use crate::fuzz::Rng;
    use crate::guard;
    use crate::render;

    fn no_images(_: &str, _: u16) -> Result<Bitmap, String> {
        Err("not found".into())
    }

    fn try_print(template: &str, data: &Data) -> Result<Vec<u8>, TemplateError> {
        let options = Options::default();
        Ok(Template::parse(template)?
            .render(data, &options, &mut no_images)?
            .bytes)
    }

    fn print(template: &str, data: &Data) -> Vec<u8> {
        try_print(template, data).unwrap_or_else(|e| panic!("{e}"))
    }

    /// The bytes between the frame of every receipt.
    fn body(template: &str) -> Vec<u8> {
        let bytes = print(template, &Data::new());
        let body = bytes.strip_prefix(b"\x1B@\x1DW\x40\x02").unwrap();
        body.strip_suffix(b"\x1B@").unwrap().to_vec()
    }

    fn text(template: &str, data: &Data) -> String {
        let bytes = print(template, data);
        let page = render::render(&bytes, &render::Options::default()).unwrap();
        page.text().to_string()
    }

    fn error(template: &str) -> String {
        try_print(template, &Data::new()).unwrap_err().to_string()
    }

    fn shop() -> Data {
        let mut data = Data::new();
        data.set("shop", "Corner Bakery")
            .set("total", "9.10")
            .set("empty", "")
            .set("number", "1007")
            .push("items", [("name", "Bread"), ("price", "3.20")])
            .push(
                "items",
                [
                    (
                        "name",
                        "Coffee with a very long name that does not fit on one line",
                    ),
                    ("price", "5.90"),
                ],
            )
            .list("nothing");
        data
    }

    #[test]
    fn a_whole_receipt() {
        let template = "@# comment\n@center @bold @size 2x2 {shop}\n@rule =\n@each items\n\
                        @row {name} | {price}\n@end\n@rule\n@bold @row Total | {total}\n\n\
                        @center Thank you\n@cut";
        let page = text(template, &shop());
        let lines: Vec<&str> = page.lines().collect();
        assert_eq!(lines[0].trim(), "Corner Bakery");
        assert_eq!(lines[1], "=".repeat(48));
        assert_eq!(lines[2], format!("Bread{:>43}", "3.20"));
        assert_eq!(
            lines[3],
            format!("{:<44}5.90", "Coffee with a very long name that does not")
        );
        assert_eq!(lines[4], "fit on one line");
        assert_eq!(lines[6], format!("Total{:>43}", "9.10"));
        assert_eq!(lines[7], "");
        assert_eq!(lines[8], format!("{}Thank you", " ".repeat(19)));
        assert!(lines[12].contains("partial cut"), "{lines:?}");
    }

    #[test]
    fn exact_bytes() {
        assert_eq!(body("Hello"), b"Hello\n");
        assert_eq!(body(""), b"");
        assert_eq!(body("\n"), b"\n");
        assert_eq!(body("  a  b"), b"  a  b\n");
        assert_eq!(body("@@home"), b"@home\n");
        assert_eq!(body("  @@home"), b"  @home\n");
        assert_eq!(body("{{a}} 50% || x"), b"{a} 50% || x\n");
        // Width 2, height 1: 0x10. The style ends with the line.
        assert_eq!(body("@size 2x1 a\nb"), b"\x1D!\x10a\n\x1D!\x00b\n");
        assert_eq!(body("@size=1x2 a"), b"\x1D!\x01a\n");
        assert_eq!(
            body("@bold\na\n@bold=off b\nc\n@plain\nd"),
            b"\x1BE\x01a\n\x1BE\x00b\n\x1BE\x01c\n\x1BE\x00d\n"
        );
        assert_eq!(body("@underline=2 @inverse a"), b"\x1B-\x02\x1DB\x01a\n");
        assert_eq!(body("@right @font b a"), b"\x1Ba\x02\x1BM\x01a\n");
        assert_eq!(body("@bold=on a"), body("@bold a"));
        assert_eq!(body("@feed\n@feed 5"), b"\x1Bd\x01\x1Bd\x05");
        assert_eq!(
            body("@feed 40mm\n@feed 7dots"),
            b"\x1BJ\xFF\x1BJ\x41\x1BJ\x07"
        );
        assert_eq!(body("@cut"), b"\n\n\n\x1DVB\x00");
        assert_eq!(body("@cut full"), b"\n\n\n\x1DVA\x00");
        assert_eq!(
            body("@drawer\n@drawer 5"),
            b"\x1Bp\x00\x19\xFF\x1Bp\x01\x19\xFF"
        );
        assert_eq!(body("@beep 3"), b"\x1BB\x03\x02");
        assert_eq!(body("@logo 2"), b"\x1Cp\x02\x00");
        assert_eq!(body("Caf\u{e9}"), b"Caf\x1C.\x1Bt\x00\x82\n");
        assert_eq!(body("@codepage pc850\n\u{e9}"), b"\x1C.\x1Bt\x02\x82\n");
    }

    #[test]
    fn long_text_wraps_at_words() {
        let words = "The quick brown fox jumps over the lazy dog and runs away";
        assert_eq!(
            wrap(words, 20),
            [
                "The quick brown fox",
                "jumps over the lazy",
                "dog and runs away"
            ]
        );
        assert_eq!(wrap("exactly five", 7), ["exactly", "five"]);
        assert_eq!(wrap("abcdefgh ij", 3), ["abc", "def", "gh", "ij"]);
        assert_eq!(wrap("  ab cd", 5), ["  ab", "cd"]);
        assert_eq!(wrap("", 5), [""]);
        assert_eq!(wrap("a\tb  ", 5), ["a b  "]);
        assert_eq!(wrap("a b     ", 5), ["a b  "]);
        assert_eq!(wrap("          ", 5), ["     "]);
        assert_eq!(wrap("       ab", 5), ["", "  ab"]);
        let mut data = Data::new();
        data.set("a", "one\r\ntwo");
        assert_eq!(text("{a}", &data), "one\ntwo\n");
        // Double width leaves 24 columns, font B has 64.
        let long = "x".repeat(60);
        assert_eq!(text(&format!("@size 2x1 {long}"), &data).lines().count(), 3);
        assert_eq!(text(&format!("@font b {long}"), &data).lines().count(), 1);
    }

    #[test]
    fn columns() {
        let layout = parse_columns("* 5r 9r").unwrap();
        let row = |cells: &[&str], columns| {
            let cells: Vec<String> = cells.iter().map(ToString::to_string).collect();
            table_row(
                &cells,
                layout.as_deref().filter(|l| l.len() == cells.len()),
                columns,
            )
        };
        assert_eq!(
            row(&["Coffee black", "2", "7.00"], 24).unwrap(),
            ["Coffee       2      7.00", "black                   "]
        );
        // An amount with a no-break space, as French number formats have it.
        // Each half would fit in the column of 6.
        let narrow = parse_columns("* 6r").unwrap();
        for amount in ["1\u{a0}234,50", "1\u{202F}234,50"] {
            assert!(row(&["a", "1", &format!("{amount} x")], 24).is_ok());
            let cells = ["a".to_string(), amount.to_string()];
            let error = table_row(&cells, narrow.as_deref(), 24).unwrap_err();
            assert!(error.contains("does not fit in a column of 6"), "{error}");
        }
        // Automatic widths.
        assert_eq!(row(&["Total", "9.10"], 16).unwrap(), ["Total       9.10"]);
        assert_eq!(row(&["a", "b", "c", "d"], 32).unwrap()[0].len(), 32);
        assert_eq!(row(&["", ""], 8).unwrap(), [" ".repeat(8)]);
        assert!(row(&["a", "1234567", "c"], 48)
            .unwrap_err()
            .contains("1234567"));
        assert!(row(&["a", "b", "c"], 16).unwrap_err().contains("need 17"));
        assert!(row(&["a", "b"], 2).is_err());
        assert!(parse_columns("1").is_err() && parse_columns("0 *").is_err());
        assert!(parse_columns("5 x").is_err() && parse_columns("AUTO").unwrap().is_none());

        let page = text("@columns 4 *c 6r\n@row a||b | mid | 1.00", &Data::new());
        assert_eq!(
            page,
            format!("a|b {}mid{}  1.00\n", " ".repeat(17), " ".repeat(18))
        );
        // 47 characters for two columns: the first one gets the odd one.
        let page = text("@columns *r *r\n@row a | b", &Data::new());
        assert_eq!(page, format!("{}a {}b\n", " ".repeat(23), " ".repeat(22)));
        let page = text("@columns 4 4\n@columns auto\n@row a | b", &Data::new());
        assert_eq!(page.trim_end().len(), 48);
    }

    #[test]
    fn blocks() {
        let template = "@if empty\nA\n@end\n@if number\nB{number}\n@end\n@if nothing\nC\n@end\n\
                        @if items\n  @each items\n    @if price\n{price}\n    @end\n  @end\n@end";
        assert_eq!(text(template, &shop()), "B1007\n3.20\n5.90\n");
        let template = Template::parse(template).unwrap();
        assert_eq!(template.lists(), ["items"]);
        let twice = Template::parse("@each a\nx\n@end\n@each a\ny\n@end").unwrap();
        assert_eq!(twice.lists(), ["a"]);
        let fields: Vec<_> = template.fields().iter().map(|f| (f.name, f.list)).collect();
        assert_eq!(
            fields,
            [
                ("empty", None),
                ("number", None),
                ("nothing", None),
                ("price", Some("items"))
            ]
        );
    }

    #[test]
    fn codes_are_checked_and_sized() {
        // The check digit is added; three dots per module fit.
        assert_eq!(
            body("@center @barcode ean13 400399415548"),
            b"\x1Ba\x01\x1DH\x02\x1Df\x00\x1Dh\x50\x1Dw\x03\x1DkC\x0D4003994155486"
        );
        assert_eq!(
            body("@barcode code128 height=50 width=2 text=none No{{1"),
            b"\x1DH\x00\x1Df\x00\x1Dh\x32\x1Dw\x02\x1DkI\x07{BNo{{1"
        );
        for (template, sent) in [
            ("@barcode upc-e 425261", &b"\x1DkB\x0C042100005264"[..]),
            ("@barcode codabar a12b", b"\x1DkG\x04A12B"),
            ("@barcode code39 *AB*", b"\x1DkE\x02AB"),
        ] {
            assert!(body(template).ends_with(sent), "{template}");
        }
        let long = body("@barcode code39 ABCDEFGHIJKL");
        assert!(long.windows(3).any(|w| w == b"\x1Dw\x02"), "{long:X?}");
        let mut qr = EscPos::new();
        qr.qr(b"https://example.com/", 6, QrErrorCorrection::Medium)
            .unwrap();
        assert_eq!(body("@qr https://example.com/"), qr.as_bytes());
        let mut qr = EscPos::new();
        qr.qr(b"a=b", 3, QrErrorCorrection::High).unwrap();
        assert_eq!(body("@qr ec=h size=3 a=b"), qr.as_bytes());
        let mut pdf417 = EscPos::new();
        pdf417.pdf417(b"M1 a=b", &Pdf417::default()).unwrap();
        assert_eq!(body("@pdf417 M1 a=b"), pdf417.as_bytes());
        // 70 digits need 29 modules if the printer packs them and 37 if not.
        // On paper of 576 dots only the first would fit with 16 dots each.
        let digits = "1234567890".repeat(7);
        assert_eq!(
            qr::modules(digits.as_bytes(), QrErrorCorrection::Medium),
            Ok(29)
        );
        assert!(error(&format!("@qr size=16 {digits}")).contains("up to 592 dots"));
        assert!(body(&format!("@qr {digits}"))
            .windows(3)
            .any(|w| w == [49, 67, 6]));
        // A long text gets smaller modules.
        let mut data = Data::new();
        data.set("long", "x".repeat(900));
        let bytes = print("@qr ec=l {long}", &data);
        assert!(bytes.windows(3).any(|w| w == [49, 67, 5]));
    }

    #[test]
    fn code128_sets() {
        assert_eq!(code128("123456").unwrap(), b"{C\x0C\x22\x38");
        assert_eq!(code128("12345").unwrap(), b"{B1{C\x17\x2D");
        assert_eq!(code128("1234a").unwrap(), b"{C\x0C\x22{Ba");
        assert_eq!(code128("a1234").unwrap(), b"{Ba{C\x0C\x22");
        assert_eq!(code128("No.123456").unwrap(), b"{BNo.{C\x0C\x22\x38");
        assert_eq!(code128("a12345b").unwrap(), b"{Ba12345b");
        assert_eq!(code128("a123456b{").unwrap(), b"{Ba{C\x0C\x22\x38{Bb{{");
        assert!(code128("\u{e4}").is_err());
        let mut rng = Rng::new(9);
        for _ in 0..2_000 {
            let text: String = (0..1 + rng.below(20))
                .map(|_| char::from(*rng.pick(&[b"0", b"7", b"9", b"a", b"{"]).first().unwrap()))
                .collect();
            let code = Barcode::from_command(8, &code128(&text).unwrap(), 2).unwrap();
            assert_eq!(code.text(), text);
        }
    }

    #[test]
    fn images_come_from_the_caller() {
        let template = Template::parse("@center @image {file}.png").unwrap();
        let mut data = Data::new();
        data.set("file", "logo");
        let options = Options {
            width_dots: 384,
            ..Options::default()
        };
        let mut asked = Vec::new();
        let receipt = template
            .render(&data, &options, &mut |name, width| {
                asked.push((name.to_string(), width));
                Ok(Bitmap::new(9, vec![0xFF, 0xFF, 0x01, 0x80]).unwrap())
            })
            .unwrap();
        assert_eq!(asked, [("logo.png".to_string(), 384)]);
        let image = b"\x1Ba\x01\x1Dv0\x00\x02\x00\x02\x00\xFF\x80\x01\x80";
        assert!(receipt.bytes.windows(image.len()).any(|w| w == image));
        let mut full = |_: &str, width| Ok(Bitmap::new(width, vec![0; 48]).unwrap());
        assert!(template.render(&data, &options, &mut full).is_ok());
        let mut wide = |_: &str, _| Ok(Bitmap::new(385, vec![0; 49]).unwrap());
        let error = template.render(&data, &options, &mut wide).unwrap_err();
        assert_eq!(
            error.to_string(),
            "line 1: image logo.png is 385 dots wide, the paper has 384"
        );
        assert_eq!(
            error_of(&template, &data),
            "line 1: image logo.png: not found"
        );
    }

    fn error_of(template: &Template, data: &Data) -> String {
        template
            .render(data, &Options::default(), &mut no_images)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn errors_name_the_line() {
        for (template, want) in [
            ("a\n{name}", "line 2: there is no value for {name}"),
            ("{", "line 1: a { without }"),
            ("a } b", "line 1: a single }"),
            ("{a b}", "is not a name"),
            ("{}", "a name is missing"),
            ("\n\n@foo bar", "line 3: unknown directive @foo"),
            ("@", "needs @@"),
            ("@bold off", "write @bold=off"),
            ("@bold=maybe x", "use on or off"),
            ("@left=1 x", "@left has no value"),
            ("@qr=1 x", "cannot have ="),
            ("@size 9x1 a", "from 1x1 to 8x8"),
            ("@size", "from 1x1 to 8x8"),
            ("@font c", "needs a or b"),
            ("@rule --", "one character"),
            ("@row only", "at least two cells"),
            (
                "@columns 5 5 5\n@row a | b",
                "line 2: this row has 2 cells, @columns has 3",
            ),
            (
                "@columns 40 20\n@row a | b",
                "need 61 characters, the line has 48",
            ),
            ("@barcode ean14 1", "unknown barcode kind"),
            ("@barcode ean13", "no data"),
            ("@barcode ean13 width=1 1", "2 to 6"),
            (
                "@barcode ean13 4003994155480",
                "line 1: @barcode: \"4003994155480\"",
            ),
            (
                "@barcode code39 width=4 ABCDEFGHIJKLMNOP",
                "dots, the paper has 576",
            ),
            ("@qr", "no data"),
            ("@pdf417", "@pdf417"),
            (
                "@qr size=16 https://example.com/a/very/long/path/to/some/page/of/this/web/site",
                "dots, the paper has 576",
            ),
            ("@qr ec=x a", "l, m, q or h"),
            ("@logo 0", "1 to 255"),
            ("@feed 0", "@feed takes"),
            ("@feed 501mm", "@feed takes"),
            ("@feed 3cm", "@feed takes"),
            ("@cut half", "partial or full"),
            ("@drawer 3", "pin 2 or 5"),
            ("@beep 10", "1 to 9"),
            ("@codepage pc999", "unknown code page"),
            (
                "@codepage pc437\n\u{20AC}",
                "no character for \u{20AC} (U+20AC)",
            ),
            ("\u{1F600}", "U+1F600"),
            ("a\x1Bb", "control character U+001B"),
            ("@end", "@end without"),
            ("a\n@if x\nb", "line 2: this block has no @end"),
            (
                "@each x\n@each y\n@end\n@end",
                "line 2: @each cannot stand inside",
            ),
            ("@bold @each x", "must stand alone"),
            ("@end x", "unexpected text"),
            ("@each x\n@end", "there is no list x"),
            ("@if x\n@end", "there is no value for {x}"),
        ] {
            let message = error(template);
            assert!(message.contains(want), "{template:?} gave: {message}");
        }
        let deep = "@if a\n".repeat(MAX_DEPTH + 1);
        assert!(error(&deep).starts_with(&format!("line {}:", MAX_DEPTH + 1)));

        let error = |template| try_print(template, &shop()).unwrap_err().to_string();
        assert_eq!(
            error("@each items\n{nmae}\n@end"),
            "line 2: items, row 1: there is no value for {nmae}"
        );
        assert!(error("{items}").contains("is a list"));
        assert!(error("@barcode code128 {empty}").contains("has no data"));
        assert!(error("@qr {empty}").contains("is empty"));
        assert!(error("@row a | {shop} x\n@columns * 3r\n@row a | {shop}").contains("line 3"));
    }

    #[test]
    fn values_cannot_send_commands() {
        let mut data = Data::new();
        for bad in ["\x1B@", "a\x00", "\x1Fw\x01", "\x7F", "\u{9B}", "a\rb"] {
            data.set("v", bad);
            for template in ["{v}", "@row {v} | x", "@qr {v}", "@barcode code128 {v}"] {
                assert!(try_print(template, &data).is_err(), "{bad:?} in {template}");
            }
        }
        // Directives and braces in values are text.
        data.set("v", "@cut {v}");
        assert_eq!(text("{v}", &data), "@cut {v}\n");
        data.set("v", "BEGIN:VCARD\r\nEND:VCARD\r\n");
        let bytes = print("@qr {v}", &data);
        assert!(bytes.windows(22).any(|w| w == b"BEGIN:VCARD\r\nEND:VCARD"));
    }

    #[test]
    fn missing_characters_can_be_replaced() {
        let options = Options {
            replace_missing: true,
            ..Options::default()
        };
        let receipt = Template::parse("ok\nHi \u{1F600}!")
            .unwrap()
            .render(&Data::new(), &options, &mut no_images)
            .unwrap();
        assert!(receipt.bytes.windows(5).any(|w| w == b"Hi ?!"));
        assert_eq!(receipt.warnings.len(), 1);
        assert_eq!(receipt.warnings[0].line, 2);
    }

    #[test]
    fn random_templates_never_panic_and_never_configure() {
        const PIECES: &[&str] = &[
            "@",
            "@@",
            "@# ",
            "@bold ",
            "@bold=off ",
            "@center ",
            "@size 3x2 ",
            "@size 8x8 ",
            "@font b ",
            "@row ",
            "@columns ",
            "@each l",
            "@if v",
            "@end",
            "@rule ",
            "@qr ",
            "@barcode ean8 ",
            "@barcode code128 ",
            "@barcode itf ",
            "@feed ",
            "@cut",
            "@drawer",
            "@logo 1",
            "@image x",
            "@plain",
            "@inverse ",
            "@underline=2 ",
            "@codepage pc852",
            "{v}",
            "{w}",
            "{",
            "}",
            "{{",
            "}}",
            "|",
            "||",
            "\n",
            "\n",
            "\n",
            " ",
            "  ",
            "12",
            "1234567",
            "word",
            "* 3r ",
            "\u{e9}",
            "\u{159}",
            "\u{4e2d}",
            "\t",
            "size=2 ",
            "=",
        ];
        let mut data = Data::new();
        data.set("v", "Value \u{20AC} {x} | @cut")
            .push("l", [("w", "row one")])
            .push("l", [("w", "a longer second row")]);
        let mut rng = Rng::new(0x7E4A);
        let mut printed = 0;
        for i in 0..20_000 {
            let template: String = (0..rng.below(14))
                .map(|_| *rng.pick(&PIECES.iter().collect::<Vec<_>>()))
                .collect();
            let options = Options {
                width_dots: [1, 100, 384, 576][rng.below(4)],
                code_page: None,
                replace_missing: i % 2 == 0,
            };
            let mut image = |_: &str, _| Ok(Bitmap::new(8, vec![1, 2, 3]).unwrap());
            let Ok(template) = Template::parse(&template) else {
                continue;
            };
            template.fields();
            let Ok(receipt) = template.render(&data, &options, &mut image) else {
                continue;
            };
            printed += 1;
            assert!(guard::inspect(&receipt.bytes).findings().is_empty());
            for command in decode(&receipt.bytes) {
                assert!(!matches!(
                    command.kind,
                    Kind::Unknown | Kind::Truncated { .. }
                ));
            }
        }
        assert!(printed > 1_000, "only {printed} templates were valid");
    }
}
