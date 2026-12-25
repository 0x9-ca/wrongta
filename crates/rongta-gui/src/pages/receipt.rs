//! Receipts, vouchers and other slips from the template language of
//! [`rongta_escpos::receipt`].
//!
//! The user edits a design, fills in its values and sees the paper. A file
//! with a table prints one receipt per row. Every receipt is a print of its
//! own ([`PageAction::Send`]), and the next one starts when the window has
//! told the page how the last one ended ([`ReceiptPage::sent`]). A run can
//! therefore be stopped, and continues with the right receipt after paper
//! ran out.

use std::collections::BTreeMap;
use std::io::Read;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use eframe::egui;
use egui::RichText;
use rongta_app::user_files::{self, WriteMode};
use rongta_escpos::codepage::CodePage;
use rongta_escpos::receipt::{Data, Options, Receipt, Template, TemplateError};
use rongta_escpos::render::{self, render};
use rongta_escpos::Bitmap;
use rongta_image::{logo, ImageOptions};

use super::preview::Preview;
use super::{
    check_print, choice, dpi, dropped_files, labelled, main_button, paper_remark, send_button,
    split, typed_path, user_files_blocked, PageAction, PageEnv, Worker,
};

/// Largest design file. The template language has the same limit.
const MAX_DESIGN: u64 = 1 << 20;
/// Largest file with a table, and its most rows.
const MAX_TABLE: u64 = 4 << 20;
const MAX_ROWS: usize = 10_000;
/// Most receipts of one run, and the most bytes they may take together.
const MAX_RUN: usize = 500;
const MAX_RUN_BYTES: usize = 64 << 20;
/// More receipts than this are printed only after a question.
const ASK_ABOVE: usize = 5;
/// Pictures kept in memory. A table can name another one in every row.
const MAX_PICTURES: usize = 100;

const BLOCKED: &str = "Wrongta is running as administrator, so it cannot open or save designs or \
                       read their pictures. They are kept in a folder that other programs of this \
                       user can change. Close Wrongta and start it normally to use them.";

// ---------------------------------------------------------------------------
// Designs
// ---------------------------------------------------------------------------

/// A design that comes with the program, with values to show what it does.
struct BuiltIn {
    name: &'static str,
    text: &'static str,
    values: &'static [(&'static str, &'static str)],
    /// Rows of the list `items`: count, name and price.
    items: &'static [[&'static str; 3]],
}

const BUILT_IN: [BuiltIn; 4] = [
    BuiltIn {
        name: "Receipt",
        text: "\
@center @bold @size 2x2 {shop}
@center {address}
@rule
@row Receipt {number} | {date}
@rule
@each items
@row {count} x {name} | {price}
@end
@rule
@bold @size 1x2 @row Total | {total}
@if note

{note}
@end

@center Thank you!
@cut
",
        values: &[
            ("shop", "Corner Shop"),
            ("address", "1 Main Street"),
            ("number", "1001"),
            ("total", "5.70"),
        ],
        items: &[["1", "Bread", "3.20"], ["2", "Coffee", "2.50"]],
    },
    BuiltIn {
        name: "Voucher",
        text: "\
@center @bold @size 2x2 VOUCHER
@center {shop}

@center @bold @size 3x3 {amount}
@center {purpose}

@row Number | {number}
@row Valid until | {valid_until}

@center @barcode code128 {number}
@cut
",
        values: &[
            ("shop", "Corner Shop"),
            ("amount", "20.00"),
            ("purpose", "For everything in the shop"),
            ("number", "1001"),
        ],
        items: &[],
    },
    BuiltIn {
        name: "Notice",
        text: "\
@center @bold @size 2x2 {title}
@rule =

@size 2x2 {text}

@rule =
@cut
",
        values: &[
            ("title", "PLEASE NOTE"),
            ("text", "Closed today. We are back tomorrow at 9."),
        ],
        items: &[],
    },
    BuiltIn {
        name: "Queue ticket",
        text: "\
@center {shop}
@center Your number

@center @bold @size 6x6 {number}

@center Please wait until your number is called.
@cut
",
        values: &[("shop", "Corner Shop"), ("number", "1001")],
        items: &[],
    },
];

/// Lines that the buttons above the editor insert.
const INSERTS: [(&str, &str, &str); 14] = [
    (
        "Centered",
        "@center Text",
        "Text in the middle of the paper.",
    ),
    (
        "Large",
        "@bold @size 2x2 Text",
        "Bold text, twice as wide and high. Up to 8x8.",
    ),
    (
        "Line",
        "@rule",
        "A line across the paper. @rule = draws it with another character.",
    ),
    (
        "Columns",
        "@row Left | Right",
        "Columns, with | between them. The last one stands on the right.",
    ),
    (
        "Value",
        "{name}",
        "A value to fill in below or from a file.",
    ),
    (
        "List",
        "@each items\n@row {name} | {price}\n@end",
        "Repeats the lines up to @end for every row of a list.",
    ),
    (
        "Only if filled in",
        "@if note\n{note}\n@end",
        "Prints the lines up to @end only if the value or the list is not empty.",
    ),
    (
        "Barcode",
        "@barcode code128 {number}",
        "Other kinds are ean13, ean8, upc-a, code39 and itf.",
    ),
    (
        "QR code",
        "@qr https://example.com/{number}",
        "@qr size=8 sets the size of its squares in dots.",
    ),
    (
        "Picture",
        "@image logo.png",
        "A picture file from the folder of the saved designs.",
    ),
    (
        "Stored logo",
        "@logo 1",
        "A logo that is stored in the printer, by its number.",
    ),
    (
        "Blank lines",
        "@feed 2",
        "@feed 10mm sets the length of the blank paper.",
    ),
    ("Cut", "@cut", "Three blank lines and a cut."),
    (
        "Cash drawer",
        "@drawer",
        "Opens the cash drawer. @drawer 5 uses the second connector pin.",
    ),
];

/// The text of a design and where it is from.
#[derive(Clone, Debug, PartialEq)]
struct Design {
    name: String,
    text: String,
    origin: Origin,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Origin {
    /// Index in [`BUILT_IN`].
    BuiltIn(usize),
    /// The folder of the saved designs.
    Saved,
    /// Another file. It becomes a saved design with the Save button.
    File,
}

impl Design {
    fn built_in(index: usize) -> Self {
        Design {
            name: BUILT_IN[index].name.into(),
            text: BUILT_IN[index].text.into(),
            origin: Origin::BuiltIn(index),
        }
    }
}

/// Whether `name` can be the name of a file in the folder of the designs: a
/// plain name that means the same on every Windows, and never a path.
fn check_name(name: &str) -> Result<(), String> {
    let allowed = |c: char| c.is_alphanumeric() || " -_.()".contains(c);
    if name.is_empty() || name.chars().count() > 60 {
        return Err("Enter a name of 1 to 60 characters.".into());
    }
    if let Some(c) = name.chars().find(|c| !allowed(*c)) {
        return Err(format!(
            "A name cannot have the character {c:?}. Use letters, digits, spaces and - _ . ( )"
        ));
    }
    if name.starts_with(['.', ' ']) || name.ends_with(['.', ' ']) {
        return Err("A name cannot start or end with a dot or a space.".into());
    }
    // Windows opens a device for these, with any extension.
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|device| {
        let number = stem.strip_prefix(device).unwrap_or_default();
        number.chars().count() == 1 && number.chars().all(char::is_numeric)
    });
    if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
        return Err(format!("Windows does not allow the name {name}."));
    }
    Ok(())
}

fn designs_dir(env: &PageEnv<'_>) -> PathBuf {
    env.settings_dir.join("designs")
}

fn design_path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.txt"))
}

/// Names of the saved designs. No folder means none are saved yet.
fn list_designs(dir: &Path) -> Result<Vec<String>, String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("Cannot read the designs in {}: {e}", dir.display())),
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            let name = name.strip_suffix(".txt")?;
            check_name(name).ok().map(|()| name.to_string())
        })
        .take(1000)
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(names)
}

/// Read a file of at most `max` bytes. Opening a pipe or a device could wait
/// forever, so only regular files are opened.
fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let read = || -> std::io::Result<Vec<u8>> {
        if !std::fs::metadata(path)?.is_file() {
            return Err(std::io::Error::other("it is not a file"));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(max + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > max {
            let limit = max >> 20;
            return Err(std::io::Error::other(format!(
                "it is larger than {limit} MiB"
            )));
        }
        Ok(bytes)
    };
    read().map_err(|e| format!("Cannot open {}: {e}", path.display()))
}

/// The text of a file as Notepad and Excel write it: UTF-8, UTF-16 with a
/// mark in front, or the Windows code page of Western Europe.
fn file_text(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(b"PK\x03\x04") {
        return Err("This is a workbook, not a text file. In Excel, save it as CSV UTF-8.".into());
    }
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, _) = bytes.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16(&units).map_err(|_| "The text of this file is damaged.".to_string())
    };
    let text = match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes)?,
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes)?,
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => text.trim_start_matches('\u{feff}').to_string(),
            Err(_) => {
                // The printer's code page has no character for this byte.
                let bytes: Vec<u8> = bytes.iter().copied().filter(|b| *b != b'\r').collect();
                CodePage::Wpc1252.decode(&bytes)
            }
        },
    };
    if text.contains('\0') {
        return Err("This is not a text file.".into());
    }
    Ok(text.replace("\r\n", "\n"))
}

/// The pictures of `@image`. A name can come from a table, so only plain file
/// names in the folder of the designs are opened. They stay in memory, so that
/// a run prints the pictures of the preview.
#[derive(Clone, Default)]
struct Pictures {
    /// `None` while the program must not read the user's files.
    dir: Option<PathBuf>,
    known: Arc<Mutex<BTreeMap<(String, u16), Bitmap>>>,
}

impl Pictures {
    fn get(&self, name: &str, width: u16) -> Result<Bitmap, String> {
        let dir = self
            .dir
            .as_ref()
            .ok_or("pictures cannot be read as administrator")?;
        check_name(name).map_err(|e| format!("\"{name}\" is not the name of a picture. {e}"))?;
        let key = (name.to_string(), width);
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(picture) = known.get(&key) {
            return Ok(picture.clone());
        }
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("there is no picture {name} in {}", dir.display()));
        }
        let path = path
            .to_str()
            .ok_or("the path of the picture cannot be read")?;
        let raster = logo::convert(&logo::load(path)?, &ImageOptions::for_dots(width.into()))?;
        let dots = u16::try_from(raster.width()).map_err(|e| e.to_string())?;
        let picture = Bitmap::new(dots, raster.into_rows()).map_err(|e| e.to_string())?;
        if known.len() >= MAX_PICTURES {
            known.clear();
        }
        known.insert(key, picture.clone());
        Ok(picture)
    }
}

/// Insert `lines` as lines of their own below the line with the cursor, or in
/// place of that line if it is empty. Without a cursor they go in front of the
/// cut at the end, because behind it they would be on the next receipt.
/// Returns the new characters.
fn insert_lines(text: &mut String, cursor: Option<usize>, lines: &str) -> Range<usize> {
    let byte = |n: usize| text.char_indices().nth(n).map_or(text.len(), |(i, _)| i);
    let at = match (cursor, text.rfind("\n@cut")) {
        (Some(cursor), _) => byte(cursor),
        (None, Some(cut)) => cut,
        (None, None) => text.trim_end().len(),
    };
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let (from, new) = if text[start..end].trim().is_empty() {
        text.replace_range(start..end, lines);
        (start, lines.len())
    } else {
        text.insert_str(end, &format!("\n{lines}"));
        (end + 1, lines.len())
    };
    let first = text[..from].chars().count();
    first..first + text[from..from + new].chars().count()
}

/// The characters of a line, counted from 1.
fn line_range(text: &str, line: usize) -> Range<usize> {
    let mut start = 0;
    for (i, content) in text.split('\n').enumerate() {
        let end = start + content.chars().count();
        if i + 1 == line {
            return start..end;
        }
        start = end + 1;
    }
    0..0
}

/// The next number after a value that ends in digits: "A-099" gives "A-100".
fn next_number(value: &str) -> Option<String> {
    let digits = value.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let (front, number) = value.split_at(value.len() - digits);
    let mut number = number.as_bytes().to_vec();
    for digit in number.iter_mut().rev() {
        if *digit < b'9' {
            *digit += 1;
            return Some(format!("{front}{}", String::from_utf8_lossy(&number)));
        }
        *digit = b'0';
    }
    Some(format!("{front}1{}", String::from_utf8_lossy(&number)))
}

// ---------------------------------------------------------------------------
// Tables
// ---------------------------------------------------------------------------

/// The rows of a CSV file.
#[derive(Clone, Debug, PartialEq)]
struct Table {
    name: String,
    headings: Vec<String>,
    /// Line in the file and cells, as many as there are headings.
    rows: Vec<(usize, Vec<String>)>,
}

/// Headings and names are compared like this: "Valid until" is
/// `{valid_until}`.
fn plain_name(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "_")
}

impl Table {
    /// Read the text of a CSV file. The first row holds the headings. The
    /// separator is a semicolon, a comma or a tab: Excel writes the one of the
    /// Windows region.
    fn parse(name: &str, text: &str) -> Result<Table, String> {
        let first = text.lines().next().unwrap_or_default();
        // Excel reads the separator from such a line.
        let named = first
            .trim_end()
            .strip_prefix("sep=")
            .and_then(|rest| rest.chars().next());
        let (text, skipped) = match named {
            Some(_) => (text.split_once('\n').map_or("", |(_, rest)| rest), 1),
            None => (text, 0),
        };
        let separator = named.unwrap_or_else(|| {
            let line = text
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default();
            let count = |c: &char| line.matches(*c).count();
            // The last of equals wins, so the most common one stands there.
            [',', '\t', ';']
                .into_iter()
                .max_by_key(count)
                .unwrap_or(';')
        });
        let mut records = split_records(text, separator, skipped + 1)?.into_iter();
        let (_, headings) = records.next().ok_or("The file is empty.")?;
        let mut seen = Vec::new();
        for heading in headings.iter().filter(|heading| !heading.is_empty()) {
            let plain = plain_name(heading);
            if seen.contains(&plain) {
                return Err(format!("The heading \"{heading}\" is there twice."));
            }
            seen.push(plain);
        }
        let mut rows = Vec::new();
        for (line, mut cells) in records {
            while cells.len() > headings.len() && cells.last().is_some_and(String::is_empty) {
                cells.pop();
            }
            if cells.len() != headings.len() {
                return Err(format!(
                    "Line {line} has {} values, but there are {} headings. A value that contains \
                     the separator needs quotes around it.",
                    cells.len(),
                    headings.len()
                ));
            }
            rows.push((line, cells));
        }
        if rows.is_empty() {
            return Err("The file has only headings and no rows.".into());
        }
        if rows.len() > MAX_ROWS {
            return Err(format!("The file has more than {MAX_ROWS} rows."));
        }
        Ok(Table {
            name: name.into(),
            headings,
            rows,
        })
    }

    /// The column for `{name}`.
    fn column(&self, name: &str) -> Option<usize> {
        let exact = self.headings.iter().position(|heading| heading == name);
        exact.or_else(|| {
            let name = plain_name(name);
            self.headings
                .iter()
                .position(|heading| plain_name(heading) == name)
        })
    }

    /// A number that Excel has shortened, in one of `columns`. The digits are
    /// lost, so a barcode of it would be wrong.
    fn shortened(&self, columns: &[usize]) -> Option<(usize, &str)> {
        let short = |value: &str| {
            value.split_once("E+").is_some_and(|(number, power)| {
                let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
                number.starts_with(|c: char| c.is_ascii_digit())
                    && digits(&number.replace(['.', ','], ""))
                    && !power.is_empty()
                    && digits(power)
            })
        };
        self.rows.iter().find_map(|(line, cells)| {
            let value = columns
                .iter()
                .map(|column| &cells[*column])
                .find(|value| short(value))?;
            Some((*line, value.as_str()))
        })
    }
}

/// Split CSV text into records with the number of their first line. Records
/// without any content are left out.
fn split_records(
    text: &str,
    separator: char,
    first_line: usize,
) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut records = Vec::new();
    let mut line = first_line;
    let (mut start, mut cells, mut cell) = (line, Vec::new(), String::new());
    // The line of a quote that is still open.
    let mut quote = None;
    // A line break at the end closes the last record.
    let mut chars = text.chars().chain(['\n']).peekable();
    while let Some(c) = chars.next() {
        if quote.is_some() {
            match c {
                '"' if chars.next_if_eq(&'"').is_some() => cell.push('"'),
                '"' => quote = None,
                _ => {
                    line += usize::from(c == '\n');
                    cell.push(c);
                }
            }
            continue;
        }
        match c {
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quote = Some(line);
            }
            '\n' => {
                cells.push(std::mem::take(&mut cell).trim().to_string());
                let record = std::mem::take(&mut cells);
                if record.iter().any(|cell| !cell.is_empty()) {
                    records.push((start, record));
                }
                line += 1;
                start = line;
            }
            _ if c == separator => cells.push(std::mem::take(&mut cell).trim().to_string()),
            _ => cell.push(c),
        }
    }
    match quote {
        Some(line) => Err(format!(
            "The quote that opens in line {line} is never closed."
        )),
        None => Ok(records),
    }
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

type Values = BTreeMap<String, String>;

/// Put the values of the form together for `template`. `record` holds the
/// values of a row of the table, which come first. An empty field is an empty
/// value and no error: `@if` asks for that.
fn receipt_data(
    template: &Template,
    values: &Values,
    lists: &BTreeMap<String, Vec<Values>>,
    record: &Values,
) -> Data {
    let mut data = Data::new();
    let fields = template.fields();
    let plain = |name: &str| {
        fields
            .iter()
            .any(|field| field.list.is_none() && field.name == name)
    };
    for field in fields.iter().filter(|field| field.list.is_none()) {
        let value = record.get(field.name).or_else(|| values.get(field.name));
        data.set(field.name, value.cloned().unwrap_or_default());
    }
    for list in template.lists() {
        data.list(list);
        for row in lists.get(list).into_iter().flatten() {
            let cells = fields
                .iter()
                .filter(|field| field.list == Some(list))
                .filter_map(|field| {
                    let value = row.get(field.name).cloned().unwrap_or_default();
                    // An empty cell would hide the value of the same name.
                    (!value.is_empty() || !plain(field.name)).then_some((field.name, value))
                });
            data.push(list, cells);
        }
    }
    data
}

/// Everything the preview depends on.
#[derive(Clone, PartialEq)]
struct Inputs {
    template: Template,
    data: Data,
    options: Options,
    /// Counts how often the pictures were read again.
    pictures: u32,
}

/// A receipt as the preview shows it.
struct Shown {
    receipt: Receipt,
    /// See [`check_print`].
    check: Result<Option<String>, String>,
}

// ---------------------------------------------------------------------------
// Printing
// ---------------------------------------------------------------------------

/// Finished receipts for one press of the Print button.
struct Run {
    /// Device path of the printer. A run never goes on with another one.
    printer: String,
    /// The bytes of the receipts. Those of printed ones are dropped.
    receipts: Vec<Vec<u8>>,
    opens_drawer: bool,
    /// Paper of the first receipt in dots, 0 if unknown.
    paper_dots: usize,
    /// Receipts that are printed.
    done: usize,
    /// The window prints a receipt and has not called [`ReceiptPage::sent`].
    waiting: bool,
    stopping: bool,
}

/// Build all receipts before the first is printed, so that an error in the
/// last row does not end a run halfway. `jobs` holds a name for messages and
/// the values of each receipt.
fn build_run(
    printer: String,
    template: &Template,
    options: &Options,
    pictures: &Pictures,
    jobs: Vec<(String, Data)>,
) -> Result<Run, String> {
    let mut run = Run {
        printer,
        receipts: Vec::with_capacity(jobs.len()),
        opens_drawer: false,
        paper_dots: 0,
        done: 0,
        waiting: false,
        stopping: false,
    };
    let mut total = 0;
    for (name, data) in jobs {
        let receipt = template
            .render(&data, options, &mut |name, width| pictures.get(name, width))
            .map_err(|e| format!("{name}, {e}"))?;
        check_print(&receipt.bytes).map_err(|e| format!("{name}: {e}"))?;
        if run.receipts.is_empty() {
            let options = render::Options {
                width_dots: options.width_dots,
                ..Default::default()
            };
            run.paper_dots = render(&receipt.bytes, &options).map_or(0, |page| page.paper_dots());
        }
        run.opens_drawer |= receipt.opens_drawer;
        total += receipt.bytes.len();
        if total > MAX_RUN_BYTES {
            return Err("These receipts are too large for one run. Print fewer at a time.".into());
        }
        run.receipts.push(receipt.bytes);
    }
    Ok(run)
}

/// Something the user has to decide first.
enum Question {
    /// Open this design and lose the changes of the current one.
    Discard(Design),
    /// Replace the saved design with the name in the name field.
    Replace,
    /// Delete the saved design with this name.
    Delete(String),
    Print(Run),
}

/// A file that a worker has read.
enum Opened {
    Design(Design),
    Table(Table),
}

/// The page "Receipts".
#[derive(Default)]
pub(crate) struct ReceiptPage {
    /// The first frame has opened a design.
    started: bool,
    /// See [`user_files_blocked`].
    blocked: bool,
    /// Names of the saved designs.
    saved: Vec<String>,
    /// The design as it was opened or saved, to see changes.
    original: Option<Design>,
    name: String,
    text: String,
    /// The last text without an error, and the error of the current one.
    template: Option<Template>,
    parsed: String,
    parse_error: Option<TemplateError>,
    /// The last cursor position in the editor, in characters.
    cursor: Option<usize>,
    /// Characters that the editor selects in the next frame.
    select: Option<Range<usize>>,

    /// Values by name. They stay when another design is opened: the shop has
    /// the same name on a voucher.
    values: Values,
    lists: BTreeMap<String, Vec<Values>>,
    replace_missing: bool,
    /// How many to print without a table.
    copies: usize,
    /// The value that goes up by one with every receipt.
    count_up: Option<String>,

    table_path: String,
    reader: Worker<Opened>,
    read_error: Option<String>,
    table: Option<Table>,
    /// First and last row to print, counted from 1.
    from: usize,
    to: usize,

    pictures: Pictures,
    pictures_read: u32,
    renderer: Worker<Result<Shown, TemplateError>>,
    rendering: Option<Inputs>,
    rendered: Option<(Inputs, Result<Shown, TemplateError>)>,
    /// The last receipt without an error.
    paper: Vec<u8>,
    preview: Preview,

    builder: Worker<Run>,
    question: Option<Question>,
    /// The question was on the screen in the last frame.
    asked: bool,
    run: Option<Run>,
    /// How the last run ended.
    message: Option<String>,
}

impl ReceiptPage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) -> Vec<PageAction> {
        let mut actions = Vec::new();
        if !self.started {
            self.started = true;
            self.blocked = !cfg!(test) && user_files_blocked();
            self.copies = 1;
            self.list_saved(env, &mut actions);
            self.open(Design::built_in(0));
        }
        self.pictures.dir = (!self.blocked).then(|| designs_dir(env));
        self.take_drop(ui, env, &mut actions);
        self.follow_workers(ui.ctx(), env, &mut actions);
        self.question_ui(ui.ctx(), env, &mut actions);
        split(
            ui,
            "receipt",
            self,
            |ui, page| {
                ui.heading("Receipts");
                ui.label(
                    RichText::new(
                        "No print of these designs on an RP332 is recorded yet. Print one receipt \
                         before you print many.",
                    )
                    .weak(),
                );
                // The run goes on with what it was started with.
                ui.add_enabled_ui(!page.is_busy(), |ui| {
                    page.design_ui(ui, env, &mut actions);
                    ui.add_space(8.0);
                    page.editor_ui(ui);
                    ui.add_space(8.0);
                    page.table_ui(ui, env);
                    ui.add_space(8.0);
                    page.values_ui(ui);
                });
                ui.add_space(8.0);
                page.print_ui(ui, env);
            },
            |ui, page| {
                if page.error().is_some() && !page.paper.is_empty() {
                    ui.label(RichText::new("The receipt before the error:").weak());
                }
                if !page.paper.is_empty() {
                    page.preview.show(ui, &page.paper, env.width_dots);
                }
            },
        );
        actions.extend(self.continue_run(env));
        actions
    }

    /// The next receipt of a run. The window calls this in every frame in
    /// which it does not show the page, so that a run goes on there.
    pub(crate) fn continue_run(&mut self, env: &PageEnv<'_>) -> Option<PageAction> {
        let run = self.run.as_mut()?;
        if run.waiting {
            return None;
        }
        if run.stopping {
            self.end_run("Stopped.");
            return None;
        }
        if env
            .printer
            .is_none_or(|printer| printer.path != run.printer)
        {
            self.end_run("Stopped, because the printer of this run is not selected any more.");
            return None;
        }
        if !env.ready {
            return None;
        }
        run.waiting = true;
        let data = std::mem::take(&mut run.receipts[run.done]);
        let label = match run.receipts.len() {
            1 => "Print receipt".into(),
            total => format!("Print receipt {} of {total}", run.done + 1),
        };
        // A QR code for a Wi-Fi network holds its password.
        let private = data.windows(5).any(|bytes| bytes == b"WIFI:");
        Some(PageAction::Send {
            label,
            data,
            private,
        })
    }

    /// The window calls this when a print of this page has ended, and also
    /// when it could not start it. The next receipt waits for it.
    pub(crate) fn sent(&mut self, ok: bool) {
        let Some(run) = self.run.as_mut().filter(|run| run.waiting) else {
            return;
        };
        run.waiting = false;
        if !ok {
            // The window shows the error itself.
            self.end_run("The last receipt failed. Check how much of it is on the paper.");
            return;
        }
        run.done += 1;
        let (done, total) = (run.done, run.receipts.len());
        let counted = self.counted().map(str::to_string);
        if let Some(value) = counted.and_then(|name| self.values.get_mut(&name)) {
            *value = next_number(value).unwrap_or_default();
        }
        if done == total {
            self.run = None;
            self.message =
                (total > 1).then(|| format!("All {total} receipts were sent to the printer."));
        }
    }

    /// What would be lost if the program were closed now, as a sentence for
    /// its question.
    pub(crate) fn unfinished(&self) -> Option<String> {
        if let Some(run) = &self.run {
            let (done, total) = (run.done, run.receipts.len());
            return Some(format!(
                "Only {done} of {total} receipts were sent to the printer."
            ));
        }
        self.is_changed().then(|| {
            format!(
                "The changes of the receipt design \"{}\" are not saved.",
                self.name
            )
        })
    }

    /// End a run early. The choices then stand on the next receipt, so that
    /// the Print button continues.
    fn end_run(&mut self, reason: &str) {
        let Some(run) = self.run.take() else { return };
        let (done, total) = (run.done, run.receipts.len());
        if total == 1 {
            self.message = Some(reason.into());
            return;
        }
        if self.table.is_some() {
            self.from += done;
        } else {
            self.copies = total - done;
        }
        let next = done + 1;
        self.message = Some(format!(
            "{reason} {done} of {total} receipts were sent to the printer. The Print button \
             continues with number {next}."
        ));
    }

    /// Whether a run is prepared, asked about or printed.
    fn is_busy(&self) -> bool {
        self.builder.is_running() || self.question.is_some() || self.run.is_some()
    }

    fn is_changed(&self) -> bool {
        self.original
            .as_ref()
            .is_some_and(|design| design.text != self.text)
    }

    fn error(&self) -> Option<&TemplateError> {
        self.parse_error.as_ref().or_else(|| {
            self.rendered
                .as_ref()
                .and_then(|(_, result)| result.as_ref().err())
        })
    }

    // Files ------------------------------------------------------------------

    fn list_saved(&mut self, env: &PageEnv<'_>, actions: &mut Vec<PageAction>) {
        self.saved.clear();
        if !self.blocked {
            match list_designs(&designs_dir(env)) {
                Ok(names) => self.saved = names,
                Err(e) => actions.push(PageAction::Error(e)),
            }
        }
    }

    /// Open a design, after a question if that would lose changes.
    fn offer(&mut self, design: Design) {
        if self.is_changed() {
            self.question = Some(Question::Discard(design));
        } else {
            self.open(design);
        }
    }

    fn open(&mut self, design: Design) {
        if let Origin::BuiltIn(index) = design.origin {
            // Show what the design does, but keep what the user has entered.
            for (name, value) in BUILT_IN[index].values {
                self.values
                    .entry((*name).into())
                    .or_insert_with(|| (*value).into());
            }
            let items = BUILT_IN[index].items;
            if !items.is_empty() {
                self.lists.entry("items".into()).or_insert_with(|| {
                    let row = |[count, name, price]: &[&str; 3]| {
                        [("count", count), ("name", name), ("price", price)]
                            .map(|(name, value)| (name.to_string(), value.to_string()))
                            .into()
                    };
                    items.iter().map(row).collect()
                });
            }
        }
        self.name = design.name.clone();
        self.text = design.text.clone();
        self.original = Some(design);
        self.cursor = None;
        self.message = None;
    }

    fn open_saved(&mut self, env: &PageEnv<'_>, name: &str, actions: &mut Vec<PageAction>) {
        let path = design_path(&designs_dir(env), name);
        match read_file(&path, MAX_DESIGN).and_then(|bytes| file_text(&bytes)) {
            Ok(text) => {
                self.offer(Design {
                    name: name.into(),
                    text,
                    origin: Origin::Saved,
                });
            }
            Err(e) => {
                actions.push(PageAction::Error(e));
                self.list_saved(env, actions);
            }
        }
    }

    /// Save the text under the name in the name field. `replace` is the
    /// user's answer about an existing design.
    fn save(&mut self, env: &PageEnv<'_>, replace: bool, actions: &mut Vec<PageAction>) {
        let name = self.name.trim().to_string();
        if self.blocked || check_name(&name).is_err() {
            return;
        }
        let dir = designs_dir(env);
        let path = design_path(&dir, &name);
        // A file that cannot be read is something else than this text, too.
        if !replace && std::fs::symlink_metadata(&path).is_ok() {
            let same = read_file(&path, MAX_DESIGN).is_ok_and(|old| old == self.text.as_bytes());
            if !same {
                self.question = Some(Question::Replace);
                return;
            }
        }
        match user_files::write(&dir, &path, &self.text, WriteMode::Atomic) {
            Ok(()) => {
                let message = format!("The design \"{name}\" is saved.");
                actions.push(PageAction::Toast { message, ok: true });
                self.name = name.clone();
                self.original = Some(Design {
                    name,
                    text: self.text.clone(),
                    origin: Origin::Saved,
                });
            }
            Err(e) => actions.push(PageAction::Error(e.into())),
        }
        self.list_saved(env, actions);
    }

    fn delete(&mut self, env: &PageEnv<'_>, name: &str, actions: &mut Vec<PageAction>) {
        if self.blocked || check_name(name).is_err() {
            return;
        }
        match std::fs::remove_file(design_path(&designs_dir(env), name)) {
            Ok(()) => {
                let message = format!("The design \"{name}\" is deleted.");
                actions.push(PageAction::Toast { message, ok: true });
                // The text stays in the editor and can be saved again.
                if let Some(design) = &mut self.original {
                    design.origin = Origin::File;
                }
            }
            Err(e) => {
                actions.push(PageAction::Error(format!(
                    "Cannot delete the design \"{name}\": {e}"
                )));
            }
        }
        self.list_saved(env, actions);
    }

    fn take_drop(&mut self, ui: &egui::Ui, env: &PageEnv<'_>, actions: &mut Vec<PageAction>) {
        let files = dropped_files(ui);
        let Some(path) = files.first() else { return };
        let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
        let problem = if self.is_busy() {
            "The file was not opened, because receipts are being printed."
        } else if extension == "txt" || extension == "csv" {
            self.read(ui.ctx(), env, path, extension == "csv");
            if files.len() == 1 {
                return;
            }
            "Only the first of the dropped files is used."
        } else {
            "Drop a design (.txt) or a table (.csv)."
        };
        actions.push(PageAction::Toast {
            message: problem.into(),
            ok: false,
        });
    }

    /// Read a design or a table from any place, which may be a slow one.
    fn read(&mut self, ctx: &egui::Context, env: &PageEnv<'_>, path: &Path, table: bool) {
        self.read_error = None;
        let path = path.to_path_buf();
        self.reader.start(ctx, env.synchronous, move || {
            let part = |part: Option<&std::ffi::OsStr>| {
                part.unwrap_or_default().to_string_lossy().into_owned()
            };
            Ok(if table {
                let text = file_text(&read_file(&path, MAX_TABLE)?)?;
                Opened::Table(Table::parse(&part(path.file_name()), &text)?)
            } else {
                let text = file_text(&read_file(&path, MAX_DESIGN)?)?;
                Opened::Design(Design {
                    name: part(path.file_stem()),
                    text,
                    origin: Origin::File,
                })
            })
        });
    }

    // Work in the background --------------------------------------------------

    fn follow_workers(
        &mut self,
        ctx: &egui::Context,
        env: &PageEnv<'_>,
        actions: &mut Vec<PageAction>,
    ) {
        // A run holds on to its table and its design.
        if !self.is_busy() {
            match self.reader.poll() {
                Some(Ok(Opened::Design(design))) => self.offer(design),
                Some(Ok(Opened::Table(table))) => {
                    self.from = 1;
                    self.to = table.rows.len().min(MAX_RUN);
                    self.table = Some(table);
                    self.message = None;
                }
                Some(Err(e)) => self.read_error = Some(e),
                None => {}
            }
        }
        match self.builder.poll() {
            Some(Ok(run)) if run.receipts.len() > ASK_ABOVE || run.opens_drawer => {
                self.question = Some(Question::Print(run));
            }
            Some(Ok(run)) => self.run = Some(run),
            Some(Err(e)) => actions.push(PageAction::Error(e)),
            None => {}
        }
        self.follow_preview(ctx, env);
    }

    /// Check the text and draw the receipt again after a change.
    fn follow_preview(&mut self, ctx: &egui::Context, env: &PageEnv<'_>) {
        if self.template.is_none() && self.parse_error.is_none() || self.parsed != self.text {
            self.parsed = self.text.clone();
            match Template::parse(&self.text) {
                Ok(template) => {
                    self.template = Some(template);
                    self.parse_error = None;
                }
                Err(e) => self.parse_error = Some(e),
            }
        }
        if let Some(result) = self.renderer.poll() {
            let result = result.unwrap_or_else(|message| Err(TemplateError { line: 1, message }));
            if let Ok(shown) = &result {
                self.paper = shown.receipt.bytes.clone();
            }
            self.rendered = self.rendering.take().map(|inputs| (inputs, result));
        }
        let Some(template) = &self.template else {
            return;
        };
        if self.renderer.is_running() {
            return;
        }
        let row = self
            .table
            .as_ref()
            .map_or(0, |table| self.from.clamp(1, table.rows.len()) - 1);
        let inputs = Inputs {
            data: receipt_data(template, &self.values, &self.lists, &self.record(row)),
            template: template.clone(),
            options: self.options(env),
            pictures: self.pictures_read,
        };
        if self
            .rendered
            .as_ref()
            .is_some_and(|(done, _)| *done == inputs)
        {
            return;
        }
        let pictures = self.pictures.clone();
        self.rendering = Some(inputs.clone());
        self.renderer.start(ctx, env.synchronous, move || {
            let mut image = |name: &str, width| pictures.get(name, width);
            let receipt = inputs
                .template
                .render(&inputs.data, &inputs.options, &mut image);
            Ok(receipt.map(|receipt| Shown {
                check: check_print(&receipt.bytes),
                receipt,
            }))
        });
    }

    fn options(&self, env: &PageEnv<'_>) -> Options {
        Options {
            width_dots: env.width_dots,
            code_page: None,
            replace_missing: self.replace_missing,
        }
    }

    /// Names of the values that are not in a list, and the column of the
    /// table that each one comes from.
    fn plain_fields(&self) -> Vec<(String, Option<usize>)> {
        let Some(template) = &self.template else {
            return Vec::new();
        };
        let fields = template
            .fields()
            .into_iter()
            .filter(|field| field.list.is_none());
        fields
            .map(|field| {
                let column = self
                    .table
                    .as_ref()
                    .and_then(|table| table.column(field.name));
                (field.name.to_string(), column)
            })
            .collect()
    }

    /// The values that come from a row of the table, counted from 0.
    fn record(&self, row: usize) -> Values {
        let Some(table) = &self.table else {
            return Values::new();
        };
        let cells = &table.rows[row].1;
        self.plain_fields()
            .into_iter()
            .filter_map(|(name, column)| Some((name, cells[column?].clone())))
            .collect()
    }

    // The parts of the page ---------------------------------------------------

    fn design_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>, actions: &mut Vec<PageAction>) {
        let origin = self.original.as_ref().map(|design| design.origin);
        let mut built_in = None;
        let mut saved = None;
        ui.horizontal_wrapped(|ui| {
            let list = labelled(ui, "Design", |ui| {
                let shown = self
                    .original
                    .as_ref()
                    .map_or("", |design| design.name.as_str());
                egui::ComboBox::from_id_salt("design")
                    .selected_text(shown)
                    .show_ui(ui, |ui| {
                        for (i, design) in BUILT_IN.iter().enumerate() {
                            let selected = origin == Some(Origin::BuiltIn(i));
                            let text = format!("{} (example)", design.name);
                            if ui.selectable_label(selected, text).clicked() {
                                built_in = Some(i);
                            }
                        }
                        for name in &self.saved {
                            let selected = origin == Some(Origin::Saved) && name == shown;
                            if ui.selectable_label(selected, name).clicked() {
                                saved = Some(name.clone());
                            }
                        }
                    })
                    .response
            });
            if list.clicked() {
                self.list_saved(env, actions);
            }
            if self.is_changed() {
                ui.label(RichText::new("changed").weak());
            }
        });
        if let Some(index) = built_in {
            self.offer(Design::built_in(index));
        } else if let Some(name) = saved {
            self.open_saved(env, &name, actions);
        }
        if self.blocked {
            ui.label(RichText::new(BLOCKED).weak());
            return;
        }
        let name = check_name(self.name.trim());
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Name", |ui| {
                let width = ui.available_width().min(200.0);
                ui.add(egui::TextEdit::singleline(&mut self.name).desired_width(width))
            });
            let save = ui
                .add_enabled(name.is_ok(), egui::Button::new("Save design"))
                .on_disabled_hover_text("The design needs another name.");
            if save.clicked() {
                self.save(env, false, actions);
            }
            if let Some(Design {
                origin: Origin::Saved,
                name,
                ..
            }) = &self.original
            {
                if ui.button("Delete design").clicked() {
                    self.question = Some(Question::Delete(name.clone()));
                }
            }
        });
        if let Err(e) = name {
            ui.label(RichText::new(e).color(ui.visuals().warn_fg_color));
        }
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        // Whoever only fills in values can fold the text away. "Show the
        // line" opens it again.
        egui::CollapsingHeader::new("Edit the design")
            .default_open(true)
            .open(self.select.is_some().then_some(true))
            .show(ui, |ui| self.text_ui(ui));
        if let Some(e) = self.error().cloned() {
            ui.horizontal_wrapped(|ui| {
                let text = format!("Line {}: {}", e.line, e.message);
                ui.label(RichText::new(text).color(ui.visuals().error_fg_color));
                if ui.button("Show the line").clicked() {
                    self.select = Some(line_range(&self.text, e.line));
                }
            });
        }
        if self.text.contains("@image") {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Read the pictures again").clicked() {
                    let mut known = self
                        .pictures
                        .known
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    known.clear();
                    self.pictures_read += 1;
                }
                if let Some(dir) = &self.pictures.dir {
                    let text = format!("Put the picture files into {}", dir.display());
                    ui.label(RichText::new(text).weak());
                }
            });
        }
        ui.collapsing("How a design works", |ui| {
            for text in [
                "Every line prints as it is and wraps at the edge of the paper, unless it starts \
                 with @.",
                "A word in braces, such as {number}, is a value. Fill it in below, or take it from \
                 a file with one receipt per row.",
                "@center, @right, @bold, @underline, @inverse and @size 2x2 change the look of the \
                 text behind them. Alone on a line they stay on, until @plain ends all of them.",
                "Two at signs, @@, print one at the start of a line. {{ and }} print braces, and \
                 || prints a bar in a row with columns.",
                "A line that starts with @# is a note for you and does not print.",
                "The buttons above insert the other directives. Point at one to see what it does.",
            ] {
                ui.label(text);
            }
        });
    }

    fn text_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Insert:");
            for (name, lines, help) in INSERTS {
                let help = format!("{help}\n\n{lines}");
                if ui.small_button(name).on_hover_text(help).clicked() {
                    self.select = Some(insert_lines(&mut self.text, self.cursor, lines));
                }
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("design text")
            .max_height(300.0)
            .show(ui, |ui| {
                let label = ui.label("Text of the design");
                let edit = egui::TextEdit::multiline(&mut self.text)
                    .id(ui.scope_id().with("design text"))
                    .font(egui::TextStyle::Monospace)
                    .desired_rows(10)
                    .desired_width(f32::INFINITY);
                let mut output = edit.show(ui);
                output.response.response = output.response.response.labelled_by(label.id);
                if let Some(range) = self.select.take() {
                    // Selected, so that typing replaces the inserted text.
                    let ends = [range.start, range.end].map(egui::text::CCursor::new);
                    let place = output.galley.pos_from_cursor(ends[1]);
                    ui.scroll_to_rect(place.translate(output.galley_pos.to_vec2()), None);
                    let range = egui::text::CCursorRange::two(ends[0], ends[1]);
                    output.state.cursor.set_char_range(Some(range));
                    output.state.store(ui.ctx(), output.response.id);
                    output.response.request_focus();
                    self.cursor = Some(ends[1].index.0);
                } else if let Some(range) = output.cursor_range {
                    self.cursor = Some(range.primary.index.0);
                }
            });
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) {
        let Some(table) = &self.table else {
            ui.collapsing("One receipt for every row of a file", |ui| {
                self.table_file_ui(ui, env)
            });
            // A dropped file can fail while this part is closed.
            if let Some(e) = &self.read_error {
                ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
            }
            return;
        };
        let fields = self.plain_fields();
        let used: Vec<usize> = fields.iter().filter_map(|(_, column)| *column).collect();
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            ui.strong(&table.name);
            ui.label(format!("{} rows", table.rows.len()));
            close = ui.button("Close file").clicked();
        });
        let unused: Vec<&str> = (table.headings.iter().enumerate())
            .filter(|(i, heading)| !used.contains(i) && !heading.is_empty())
            .map(|(_, heading)| heading.as_str())
            .collect();
        if !unused.is_empty() {
            let text = format!(
                "Columns that the design does not use: {}",
                unused.join(", ")
            );
            ui.label(RichText::new(text).weak());
        }
        if let Some((line, value)) = table.shortened(&used) {
            let text = format!(
                "Line {line} has the value {value}. Excel has shortened a long number and lost its \
                 digits. Format the column as text in Excel, enter the numbers again and save the \
                 file."
            );
            ui.label(RichText::new(text).color(ui.visuals().warn_fg_color));
        }
        let rows = table.rows.len();
        ui.horizontal_wrapped(|ui| {
            for (name, row) in [("From row", &mut self.from), ("to row", &mut self.to)] {
                labelled(ui, name, |ui| {
                    ui.add(egui::DragValue::new(row).range(1..=rows))
                });
            }
        });
        ui.label(
            RichText::new("Row 1 is the one below the headings. The preview shows the first row.")
                .weak(),
        );
        if close {
            self.table = None;
        }
    }

    fn table_file_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) {
        ui.label(
            "The first row of the file holds the names of the values, such as number and shop. In \
             Excel, save the sheet as CSV UTF-8.",
        );
        ui.horizontal_wrapped(|ui| {
            let field = labelled(ui, "CSV file", |ui| {
                let width = ui.available_width().min(260.0);
                ui.add(egui::TextEdit::singleline(&mut self.table_path).desired_width(width))
            });
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let path = typed_path(&self.table_path).to_string();
            let open = ui.add_enabled(!path.is_empty(), egui::Button::new("Open file"));
            if open.clicked() || enter && !path.is_empty() {
                self.read(ui.ctx(), env, Path::new(&path), true);
            }
            if self.reader.is_running() {
                ui.spinner();
            }
        });
        ui.label(RichText::new("Or drop the file on this window.").weak());
    }

    fn values_ui(&mut self, ui: &mut egui::Ui) {
        let plain = self.plain_fields();
        let Some(template) = &self.template else {
            return;
        };
        let (fields, lists) = (template.fields(), template.lists());
        if !plain.is_empty() {
            ui.strong("Values");
        }
        let mut empty = Vec::new();
        // All fields start at the same place, as far as the names allow it.
        let font = egui::TextStyle::Body.resolve(ui.style());
        let label_width = (plain.iter())
            .map(|(name, _)| {
                let text = ui.painter().layout_no_wrap(
                    name.clone(),
                    font.clone(),
                    ui.visuals().text_color(),
                );
                text.size().x.ceil()
            })
            .fold(0.0, f32::max)
            .min(ui.available_width() * 0.4);
        for (name, column) in &plain {
            if let (Some(column), Some(table)) = (column, &self.table) {
                ui.label(format!(
                    "{name}: from the column {}",
                    table.headings[*column]
                ));
                continue;
            }
            let value = self.values.entry(name.clone()).or_default();
            ui.horizontal(|ui| {
                let label = ui.scope(|ui| {
                    ui.set_width(label_width);
                    ui.add(egui::Label::new(name).truncate())
                });
                let width = ui.available_width().min(320.0);
                let field = egui::TextEdit::multiline(value)
                    .desired_rows(1)
                    .desired_width(width);
                ui.add(field).labelled_by(label.inner.id);
            });
            if value.is_empty() {
                empty.push(name.as_str());
            }
        }
        if !empty.is_empty() {
            let text = format!("Nothing prints for the empty values: {}", empty.join(", "));
            ui.label(RichText::new(text).weak());
        }
        for list in lists {
            ui.add_space(4.0);
            ui.strong(format!("List {list}"));
            let rows = self.lists.entry(list.into()).or_default();
            let mut remove = None;
            for (i, row) in rows.iter_mut().enumerate() {
                ui.push_id((list, i), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for field in fields.iter().filter(|field| field.list == Some(list)) {
                            let value = row.entry(field.name.into()).or_default();
                            labelled(ui, field.name, |ui| {
                                ui.add(egui::TextEdit::singleline(value).desired_width(90.0))
                            });
                        }
                        if ui.small_button("Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                });
            }
            if let Some(i) = remove {
                rows.remove(i);
            }
            if ui.button(format!("Add a row to {list}")).clicked() {
                rows.push(Values::new());
            }
        }
        ui.checkbox(
            &mut self.replace_missing,
            "Print ? for characters the printer does not have",
        );
    }

    /// What the user has to change before anything can be printed.
    fn problem(&self) -> Option<String> {
        if self.error().is_some() {
            return Some("Correct the error in the design first.".into());
        }
        if let Some((_, Ok(Shown { check: Err(e), .. }))) = &self.rendered {
            return Some(e.clone());
        }
        let fields = self.plain_fields();
        if self.table.is_some() {
            if fields.iter().all(|(_, column)| column.is_none()) {
                let names: Vec<&str> = fields.iter().map(|(name, _)| name.as_str()).collect();
                return Some(format!(
                    "No heading of the file is a value of this design ({}).",
                    names.join(", ")
                ));
            }
            if self.from > self.to {
                return Some("The first row is behind the last one.".into());
            }
            if self.to - self.from >= MAX_RUN {
                return Some(format!("Choose at most {MAX_RUN} rows for one run."));
            }
        } else if let Some(name) = self.counted() {
            let value = self.values.get(name).map_or("", String::as_str);
            if next_number(value).is_none() {
                return Some(format!(
                    "The value of {name} has to end in a number to count up."
                ));
            }
        }
        None
    }

    /// The value that counts up, if this design has it. With a table the
    /// numbers come from there.
    fn counted(&self) -> Option<&str> {
        let name = self.count_up.as_deref().filter(|_| self.table.is_none())?;
        let fields = self.plain_fields();
        fields
            .iter()
            .any(|(field, _)| field == name)
            .then_some(name)
    }

    fn print_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv<'_>) {
        if let Some(remark) = paper_remark(env) {
            ui.label(RichText::new(remark).color(ui.visuals().warn_fg_color));
        }
        if let Some((_, Ok(shown))) = &self.rendered {
            let warnings = shown.receipt.warnings.iter().take(3);
            let mut remarks: Vec<String> = warnings
                .map(|w| format!("Line {}: {}", w.line, w.message))
                .collect();
            remarks.extend(shown.check.clone().ok().flatten());
            for remark in remarks {
                ui.label(RichText::new(remark).color(ui.visuals().warn_fg_color));
            }
        }
        if let Some(run) = &mut self.run {
            let text = format!(
                "Printing receipt {} of {}",
                run.done + 1,
                run.receipts.len()
            );
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(text);
                let stop = egui::Button::new("Stop after this one");
                if ui.add_enabled(!run.stopping, stop).clicked() {
                    run.stopping = true;
                }
            });
            return;
        }
        if self.table.is_none() {
            let fields = self.plain_fields();
            ui.horizontal_wrapped(|ui| {
                labelled(ui, "Copies", |ui| {
                    ui.add(egui::DragValue::new(&mut self.copies).range(1..=MAX_RUN))
                });
                // As in the design, so that they differ from the fields.
                let names: Vec<String> = fields
                    .iter()
                    .map(|(name, _)| format!("{{{name}}}"))
                    .collect();
                let mut options = vec![(None, "nothing")];
                let shown = names.iter().map(String::as_str);
                options.extend(
                    fields
                        .iter()
                        .map(|(name, _)| Some(name.as_str()))
                        .zip(shown),
                );
                let old = self.count_up.take();
                let mut counted = old.as_deref();
                choice(ui, "Count up", &mut counted, &options).on_hover_text(
                    "This value goes up by one with every receipt, for queue tickets and numbered \
                     vouchers.",
                );
                self.count_up = counted.map(str::to_string);
            });
        }
        let count = match self.table {
            Some(_) => (self.to + 1).saturating_sub(self.from),
            None => self.copies,
        };
        let text = match count {
            0 | 1 => "Print receipt".into(),
            _ => format!("Print {count} receipts"),
        };
        let problem = self.problem();
        let waiting =
            (self.is_busy() || self.rendering.is_some()).then_some("The preview is not ready yet.");
        ui.horizontal_wrapped(|ui| {
            let reason = problem.as_deref().or(waiting);
            if send_button(ui, env, main_button(ui, &text), reason) {
                self.build(ui.ctx(), env);
            }
            if self.builder.is_running() {
                ui.spinner();
            }
        });
        if let Some(problem) = problem {
            ui.label(RichText::new(problem).color(ui.visuals().warn_fg_color));
        }
        if let Some(message) = &self.message {
            ui.label(message);
        }
    }

    /// Start to build the receipts that the choices ask for.
    fn build(&mut self, ctx: &egui::Context, env: &PageEnv<'_>) {
        let (Some(template), Some(printer)) = (self.template.clone(), env.printer) else {
            return;
        };
        self.message = None;
        let mut jobs = Vec::new();
        if let Some(table) = &self.table {
            let rows = table.rows.iter().enumerate();
            for (row, (line, _)) in rows.take(self.to).skip(self.from - 1) {
                let data = receipt_data(&template, &self.values, &self.lists, &self.record(row));
                jobs.push((format!("Line {line} of the file"), data));
            }
        } else {
            let mut values = self.values.clone();
            let counted = self.counted().map(str::to_string);
            for i in 0..self.copies {
                let data = receipt_data(&template, &values, &self.lists, &Values::new());
                jobs.push((format!("Receipt {}", i + 1), data));
                if let Some(value) = counted.as_ref().and_then(|name| values.get_mut(name)) {
                    *value = next_number(value).unwrap_or_default();
                }
            }
        }
        let (options, pictures) = (self.options(env), self.pictures.clone());
        let printer = printer.path.clone();
        self.builder.start(ctx, env.synchronous, move || {
            build_run(printer, &template, &options, &pictures, jobs)
        });
    }

    fn question_ui(
        &mut self,
        ctx: &egui::Context,
        env: &PageEnv<'_>,
        actions: &mut Vec<PageAction>,
    ) {
        let Some(question) = &self.question else {
            self.asked = false;
            return;
        };
        let (title, text, yes) = match question {
            Question::Discard(design) => (
                "Lose the changes?",
                format!(
                    "The design \"{}\" has changes that are not saved. They are lost when \"{}\" \
                     is opened.",
                    self.name, design.name
                ),
                "Open without saving",
            ),
            Question::Replace => (
                "Replace the design?",
                format!(
                    "There is already a design named \"{}\" with another text.",
                    self.name.trim()
                ),
                "Replace design",
            ),
            Question::Delete(name) => (
                "Delete the design?",
                format!("The saved design \"{name}\" is deleted from this computer."),
                "Delete",
            ),
            Question::Print(run) => {
                let count = run.receipts.len();
                let mut text = match count {
                    1 => "One receipt is printed.".to_string(),
                    _ => format!("{count} receipts are printed on {}.", env.printer_name),
                };
                let mm = run.paper_dots as f64 * 25.4 / f64::from(dpi(env.printer));
                if count > 1 && run.paper_dots > 0 {
                    let metres = mm * count as f64 / 1000.0;
                    text += &format!(" They need about {metres:.1} m of paper.");
                }
                if run.opens_drawer {
                    text += match count {
                        1 => "\n\nThis design opens the cash drawer.",
                        _ => "\n\nThis design opens the cash drawer, with every receipt.",
                    };
                }
                ("Print now?", text, "Print now")
            }
        };
        let answer = ask(ctx, title, &text, yes, !self.asked);
        self.asked = true;
        let Some(answer) = answer else { return };
        let question = self.question.take();
        if !answer {
            return;
        }
        match question {
            Some(Question::Discard(design)) => self.open(design),
            Some(Question::Replace) => self.save(env, true, actions),
            Some(Question::Delete(name)) => self.delete(env, &name, actions),
            Some(Question::Print(run)) => self.run = Some(run),
            None => {}
        }
    }
}

/// Ask over the window. The keyboard starts on the button that changes
/// nothing.
fn ask(ctx: &egui::Context, title: &str, text: &str, yes: &str, first: bool) -> Option<bool> {
    let mut answer = None;
    let response = egui::Modal::new(egui::Id::unique("receipt question")).show(ctx, |ui| {
        ui.set_max_width((ctx.content_rect().width() - 80.0).clamp(160.0, 420.0));
        ui.heading(title);
        ui.label(text);
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if ui.button(yes).clicked() {
                answer = Some(true);
            }
            let cancel = ui.button("Cancel");
            if first {
                cancel.request_focus();
            }
            if cancel.clicked() {
                answer = Some(false);
            }
        });
    });
    answer.or_else(|| response.should_close().then_some(false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{
        assert_nothing_is_cut_off, dropped, printer, sent, Fixture, TestDir, User,
    };
    use rongta_escpos::decode::{decode, Kind};

    /// Somebody at the page, with a printer and a folder of their own.
    struct Desk {
        page: ReceiptPage,
        user: User,
        fixture: Fixture,
        dir: TestDir,
    }

    impl Desk {
        fn new(tag: &str) -> Self {
            let mut desk = Desk {
                page: ReceiptPage::default(),
                user: User::new(1100.0, 2400.0),
                fixture: Fixture {
                    printer: printer("80Series2"),
                    ..Default::default()
                },
                dir: TestDir::new(&format!("receipt-{tag}")),
            };
            desk.names();
            desk
        }

        fn with<T>(
            &mut self,
            act: impl FnOnce(&User, &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>) -> T,
        ) -> T {
            let env = PageEnv {
                settings_dir: self.dir.path(),
                ..self.fixture.env()
            };
            let page = &mut self.page;
            act(&self.user, &mut |ui| page.show(ui, &env))
        }

        fn click(&mut self, name: &str) -> Vec<PageAction> {
            self.names();
            self.with(|user, page| user.click(name, page))
        }

        fn fill(&mut self, name: &str, text: &str) {
            self.names();
            self.with(|user, page| user.fill(name, text, page));
        }

        fn choose(&mut self, name: &str, option: &str) -> Vec<PageAction> {
            self.click(name);
            self.click(option)
        }

        fn drop_file(&mut self, name: &str, bytes: &[u8]) -> Vec<PageAction> {
            let path = self.dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            self.with(|user, page| user.frame(dropped(&[&path]), page).0)
        }

        /// What the page shows after its work is done.
        fn names(&mut self) -> Vec<String> {
            for _ in 0..3 {
                self.with(|user, page| user.look(page));
            }
            let widgets = self.with(|user, page| user.look(page));
            widgets.into_iter().map(|widget| widget.name).collect()
        }

        #[track_caller]
        fn shows(&mut self, text: &str) {
            let names = self.names();
            assert!(
                names.iter().any(|name| name.contains(text)),
                "no {text:?} in {names:?}"
            );
        }

        /// Whether a button is there and on.
        fn is_on(&mut self, name: &str) -> bool {
            self.names();
            self.with(|user, page| user.find(name, page))
                .is_some_and(|button| button.enabled)
        }

        /// Print one receipt.
        #[track_caller]
        fn print(&mut self) -> Vec<u8> {
            let actions = self.click("Print receipt");
            let (label, data, _) = sent(&actions);
            assert_eq!(label, "Print receipt");
            let data = data.to_vec();
            self.page.sent(true);
            data
        }

        /// Tell the page how each print ended until it sends no more. Returns
        /// the texts of the receipts.
        fn finish(&mut self, mut actions: Vec<PageAction>) -> Vec<String> {
            let mut texts = Vec::new();
            while !actions.is_empty() {
                let (_, data, _) = sent(&actions);
                texts.push(text(data));
                self.page.sent(true);
                actions = self.with(|user, page| user.frame(egui::RawInput::default(), page).0);
            }
            texts
        }
    }

    fn text(data: &[u8]) -> String {
        let text = decode(data).filter_map(|command| match command.kind {
            Kind::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
            _ => None,
        });
        text.collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn every_example_prints_on_every_paper_as_the_library_builds_it() {
        let mut desk = Desk::new("examples");
        for design in &BUILT_IN {
            desk.choose("Design", &format!("{} (example)", design.name));
            for width in [384, 512, 576] {
                desk.fixture.width_dots = width;
                let data = desk.print();
                let template = Template::parse(design.text).unwrap();
                let page = &desk.page;
                let values = receipt_data(&template, &page.values, &page.lists, &Values::new());
                let options = Options {
                    width_dots: width,
                    ..Default::default()
                };
                let receipt = template
                    .render(&values, &options, &mut |_, _| Err("no pictures".into()))
                    .unwrap();
                assert_eq!(data, receipt.bytes, "{} at {width}", design.name);
                let cuts = decode(&data)
                    .filter(|c| matches!(c.kind, Kind::Cut { .. }))
                    .count();
                assert_eq!(cuts, 1);
            }
        }
        // Every directive of the buttons is one that the library knows.
        for (name, lines, _) in INSERTS {
            Template::parse(lines).unwrap_or_else(|e| panic!("{name}: {e}"));
        }
    }

    #[test]
    fn the_form_has_the_names_of_the_design() {
        let mut desk = Desk::new("form");
        desk.fill("shop", "Bakery");
        desk.click("Add a row to items");
        assert_eq!(desk.page.lists["items"].len(), 3);
        desk.page.lists.get_mut("items").unwrap()[2] =
            [("name".to_string(), "Tea".to_string())].into();
        let printed = text(&desk.print());
        assert!(
            printed.contains("Bakery") && printed.contains("Tea"),
            "{printed}"
        );
        desk.shows("Nothing prints for the empty values: date, note");
        desk.click("Remove");
        assert!(!text(&desk.print()).contains("Bread"));
        // The values stay for the next design, and only new names get one of
        // the example.
        desk.choose("Design", "Voucher (example)");
        let printed = text(&desk.print());
        assert!(
            printed.contains("Bakery") && printed.contains("20.00"),
            "{printed}"
        );
        // Directives and braces in a value are plain text.
        desk.fill("purpose", "@cut {shop}");
        assert!(text(&desk.print()).contains("@cut {shop}"));
    }

    #[test]
    fn an_error_names_its_line_and_keeps_the_last_preview() {
        let mut desk = Desk::new("error");
        let before = desk.page.paper.clone();
        assert!(!before.is_empty());
        desk.fill("Text of the design", "Hello\n@bogus\nBye");
        desk.shows("Line 2: unknown directive @bogus");
        desk.shows("The receipt before the error:");
        assert_eq!(desk.page.paper, before);
        assert!(!desk.is_on("Print receipt"));
        // The button selects the line, and typing replaces it.
        desk.click("Show the line");
        desk.names();
        let paste = vec![egui::Event::Paste("@bold World".into())];
        let input = egui::RawInput {
            events: paste,
            ..Default::default()
        };
        desk.with(|user, page| user.frame(input, page));
        assert_eq!(desk.page.text, "Hello\n@bold World\nBye");
        let printed = desk.print();
        assert!(decode(&printed).any(|command| command.kind == Kind::Bold(true)));
        // An error that only the values cause has its line, too.
        desk.fill("Text of the design", "@barcode ean13 {code}");
        desk.shows("Line 1: ");
        assert!(!desk.is_on("Print receipt"));
        desk.fill("code", "4006381333931");
        assert!(desk.is_on("Print receipt"));
    }

    #[test]
    fn the_buttons_insert_lines_at_the_cursor() {
        let mut text = String::from("Hello\n\nBye\n@cut\n");
        // Without a cursor in front of the cut.
        let new = insert_lines(&mut text, None, "@rule");
        assert_eq!(
            (text.as_str(), new),
            ("Hello\n\nBye\n@rule\n@cut\n", 11..16)
        );
        // Below the line with the cursor. The positions count characters.
        let mut text = String::from("Größe\nBye");
        let new = insert_lines(&mut text, Some(2), "@rule");
        assert_eq!((text.as_str(), new.clone()), ("Größe\n@rule\nBye", 6..11));
        assert_eq!(text.chars().skip(6).take(5).collect::<String>(), "@rule");
        // An empty line is used, and a cursor behind the text is no problem.
        let mut text = String::from("a\n\nb");
        insert_lines(&mut text, Some(2), "@rule");
        assert_eq!(text, "a\n@rule\nb");
        insert_lines(&mut text, Some(99), "@cut");
        assert_eq!(text, "a\n@rule\nb\n@cut");
        let mut text = String::new();
        insert_lines(&mut text, None, "@cut");
        assert_eq!(text, "@cut");
        assert_eq!(line_range("ab\ncd\n", 2), 3..5);
        assert_eq!(line_range("ab", 7), 0..0);

        let mut desk = Desk::new("insert");
        desk.click("Barcode");
        assert!(desk
            .page
            .text
            .ends_with("Thank you!\n@barcode code128 {number}\n@cut\n"));
        assert!(decode(&desk.print()).any(|c| matches!(c.kind, Kind::Barcode { .. })));
        // The new line is selected, so the next one goes below it.
        desk.click("Line");
        assert!(desk.page.text.ends_with("{number}\n@rule\n@cut\n"));
    }

    #[test]
    fn designs_are_saved_opened_replaced_and_deleted() {
        let mut desk = Desk::new("files");
        let folder = desk.dir.path().join("designs");
        desk.fill("Text of the design", "one");
        desk.fill("Name", "My slip");
        let actions = desk.click("Save design");
        assert!(
            matches!(actions.as_slice(), [PageAction::Toast { ok: true, .. }]),
            "{actions:?}"
        );
        assert_eq!(
            std::fs::read_to_string(folder.join("My slip.txt")).unwrap(),
            "one"
        );
        assert_eq!(desk.page.unfinished(), None);

        // Another text under the same name is a question, and Cancel keeps
        // the file.
        desk.fill("Text of the design", "two");
        assert!(desk.page.unfinished().unwrap().contains("My slip"));
        assert!(desk.click("Save design").is_empty());
        desk.click("Cancel");
        assert_eq!(
            std::fs::read_to_string(folder.join("My slip.txt")).unwrap(),
            "one"
        );
        desk.click("Save design");
        desk.click("Replace design");
        assert_eq!(
            std::fs::read_to_string(folder.join("My slip.txt")).unwrap(),
            "two"
        );

        // Opening another design would lose changes.
        desk.fill("Text of the design", "three");
        desk.choose("Design", "Notice (example)");
        desk.click("Cancel");
        assert_eq!(desk.page.text, "three");
        desk.choose("Design", "Notice (example)");
        desk.click("Open without saving");
        assert_eq!(desk.page.text, BUILT_IN[2].text);
        desk.choose("Design", "My slip");
        assert_eq!(desk.page.text, "two");

        desk.click("Delete design");
        desk.click("Cancel");
        assert!(folder.join("My slip.txt").exists());
        desk.click("Delete design");
        desk.click("Delete");
        assert!(!folder.join("My slip.txt").exists());
        assert!(desk.page.saved.is_empty());
        assert_eq!(desk.page.text, "two");
        assert!(!desk.is_on("Delete design"));
    }

    #[test]
    fn only_plain_names_become_files() {
        for good in ["a", "Größe 2", "Shop (new)", "v1.2", "Console", "COM10"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        let long = "x".repeat(61);
        for bad in [
            "", " a", "a ", ".a", "a.", "..", "a/b", r"a\b", "C:a", "a*", "a\nb", "a\"", "CON",
            "nul.png", "com1", "LPT¹", "Aux .x", &long,
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        let mut desk = Desk::new("names");
        desk.fill("Name", "../evil");
        desk.shows("A name cannot have the character '/'");
        assert!(!desk.is_on("Save design"));
    }

    #[test]
    fn as_administrator_no_file_of_the_user_is_touched() {
        let mut desk = Desk::new("blocked");
        let folder = desk.dir.path().join("designs");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("logo.png"), b"never read").unwrap();
        desk.page.blocked = true;
        desk.shows("running as administrator");
        assert!(!desk.is_on("Save design"));
        let env = PageEnv {
            settings_dir: desk.dir.path(),
            ..desk.fixture.env()
        };
        let mut actions = Vec::new();
        desk.page.name = "x".into();
        desk.page.save(&env, true, &mut actions);
        desk.page.delete(&env, "logo", &mut actions);
        assert!(actions.is_empty());
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        // The examples and printing still work, pictures do not.
        assert!(!desk.print().is_empty());
        desk.fill("Text of the design", "@image logo.png");
        desk.shows("pictures cannot be read as administrator");
    }

    #[test]
    fn pictures_come_only_from_the_folder_of_the_designs() {
        let mut desk = Desk::new("pictures");
        let folder = desk.dir.path().join("designs");
        std::fs::create_dir(&folder).unwrap();
        let picture = |shade| image::GrayImage::from_pixel(16, 4, image::Luma([shade]));
        picture(0).save(folder.join("logo.png")).unwrap();
        picture(0)
            .save(desk.dir.path().join("outside.png"))
            .unwrap();
        let black = |data: &[u8]| -> u32 {
            let bits = decode(data).filter_map(|command| match command.kind {
                Kind::Raster { data, .. } => Some(data.iter().map(|b| b.count_ones()).sum::<u32>()),
                _ => None,
            });
            bits.sum()
        };
        desk.fill("Text of the design", "@image {file}");
        desk.fill("file", "logo.png");
        assert_eq!(black(&desk.print()), 64);
        // The preview and the print keep the picture until it is read again.
        picture(255).save(folder.join("logo.png")).unwrap();
        assert_eq!(black(&desk.print()), 64);
        desk.click("Read the pictures again");
        assert_eq!(black(&desk.print()), 0);
        desk.fill("file", "../outside.png");
        desk.shows("is not the name of a picture");
        desk.fill("file", "none.png");
        desk.shows("there is no picture none.png in ");
        assert!(!desk.is_on("Print receipt"));
    }

    #[test]
    fn tables_are_read_as_excel_writes_them() {
        let parse = |text: &str| Table::parse("t.csv", &file_text(text.as_bytes()).unwrap());
        let cells = |text: &str| -> Vec<Vec<String>> {
            parse(text)
                .unwrap()
                .rows
                .into_iter()
                .map(|(_, cells)| cells)
                .collect()
        };
        for text in [
            "a;b\r\n1,5;x\r\n",
            "a,b\n\"1,5\",x",
            "\u{feff}a\tb\n1,5\tx\n\n",
            "sep=|\r\na|b\r\n1,5|x\r\n|\r\n",
            "a;b;\n1,5;x;\n",
        ] {
            assert_eq!(cells(text)[0][..2], ["1,5", "x"], "{text:?}");
            assert_eq!(cells(text).len(), 1, "{text:?}");
        }
        assert_eq!(
            cells("a,b\n\"say \"\"hi\"\"\nnow\",2"),
            [["say \"hi\"\nnow", "2"]]
        );
        // Windows-1252 and UTF-16, which older versions of Excel write.
        assert_eq!(file_text(b"Gr\xF6\xDFe \x80\r\n").unwrap(), "Größe €\n");
        let utf16: Vec<u8> = "\u{feff}Größe"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(file_text(&utf16).unwrap(), "Größe");

        let table = parse("Valid until;x\n1;2\n\n3;4").unwrap();
        assert_eq!(table.column("valid_until"), Some(0));
        assert_eq!(table.column("y"), None);
        assert_eq!(table.rows[1].0, 4);
        for (text, error) in [
            ("", "is empty"),
            ("a;b", "no rows"),
            ("a;A\n1;2", "\"A\" is there twice"),
            (
                "a;b\n1;2\n1;2;3",
                "Line 3 has 3 values, but there are 2 headings",
            ),
            ("a;b\n1", "Line 2 has 1 values"),
            ("a;b\n\"1;2\n3;4", "The quote that opens in line 2"),
            (
                &format!("a\n{}", "1\n".repeat(MAX_ROWS + 1)),
                "more than 10000 rows",
            ),
        ] {
            let message = parse(text).unwrap_err();
            assert!(message.contains(error), "{message}");
        }
        assert!(file_text(b"PK\x03\x04...")
            .unwrap_err()
            .contains("CSV UTF-8"));
        assert!(file_text(b"a\0b").is_err());

        let table = parse("ean;note\n4006381333931;1E+3 x\n5,01E+12;").unwrap();
        assert_eq!(table.shortened(&[0]), Some((3, "5,01E+12")));
        assert_eq!(table.shortened(&[1]), None);
    }

    #[test]
    fn a_table_prints_one_receipt_per_row() {
        let mut desk = Desk::new("table");
        desk.choose("Design", "Queue ticket (example)");
        desk.drop_file("t.csv", b"Number;Seat\nA1;1\nA2;2\nA3;3\n");
        desk.shows("Columns that the design does not use: Seat");
        desk.shows("number: from the column Number");
        // The preview is the first row, with the shop from the form.
        assert!(text(&desk.page.paper).contains("A1"));
        let actions = desk.click("Print 3 receipts");
        assert_eq!(sent(&actions).0, "Print receipt 1 of 3");
        assert!(!desk.is_on("Print 3 receipts"));
        let texts = desk.finish(actions);
        assert_eq!(texts.len(), 3);
        for (text, number) in texts.iter().zip(["A1", "A2", "A3"]) {
            assert!(
                text.contains(number) && text.contains("Corner Shop"),
                "{text}"
            );
        }
        desk.shows("All 3 receipts were sent to the printer.");
        // Only some rows.
        desk.page.from = 2;
        desk.page.to = 2;
        assert!(text(&desk.print()).contains("A2"));
        desk.page.from = 3;
        desk.shows("The first row is behind the last one.");
        // A file that does not belong to the design.
        desk.drop_file("t.csv", b"a;b\n1;2\n");
        desk.shows("No heading of the file is a value of this design (shop, number).");
        desk.click("Close file");
        assert!(text(&desk.print()).contains("1001"));
    }

    #[test]
    fn nothing_prints_when_one_row_is_wrong() {
        let mut desk = Desk::new("row");
        desk.fill("Text of the design", "@barcode ean13 {code}");
        desk.drop_file("t.csv", b"code\n4006381333931\n\n123\n");
        let actions = desk.click("Print 2 receipts");
        let [PageAction::Error(message)] = actions.as_slice() else {
            panic!("{actions:?}");
        };
        assert!(
            message.starts_with("Line 4 of the file, line 1: "),
            "{message}"
        );
        assert!(desk.page.run.is_none());
    }

    #[test]
    fn a_long_run_needs_an_answer_and_has_a_limit() {
        let mut desk = Desk::new("limit");
        desk.choose("Design", "Queue ticket (example)");
        let rows = |n: usize| format!("number\n{}", "7\n".repeat(n)).into_bytes();
        desk.drop_file("t.csv", &rows(MAX_RUN + 1));
        // The first rows are chosen, and more at a time are refused.
        assert!(desk.is_on("Print 500 receipts"));
        desk.page.to = MAX_RUN + 1;
        desk.shows("Choose at most 500 rows for one run.");
        assert!(!desk.is_on("Print 501 receipts"));
        desk.page.to = 6;
        assert!(desk.click("Print 6 receipts").is_empty());
        desk.shows("6 receipts are printed on Demo printer. They need about 0.");
        assert!(desk.click("Cancel").is_empty());
        assert!(desk.page.run.is_none());
        desk.click("Print 6 receipts");
        let actions = desk.click("Print now");
        assert_eq!(desk.finish(actions).len(), 6);
    }

    #[test]
    fn the_cash_drawer_opens_only_after_a_question() {
        let mut desk = Desk::new("drawer");
        desk.fill("Text of the design", "Paid\n@drawer\n@cut");
        assert!(desk.click("Print receipt").is_empty());
        desk.shows("This design opens the cash drawer.");
        assert!(desk.click("Cancel").is_empty());
        desk.click("Print receipt");
        let actions = desk.click("Print now");
        let (_, data, _) = sent(&actions);
        assert!(decode(data).any(|command| matches!(command.kind, Kind::Drawer { .. })));
    }

    #[test]
    fn a_run_stops_and_continues_with_the_right_receipt() {
        let mut desk = Desk::new("stop");
        desk.choose("Design", "Queue ticket (example)");
        desk.fill("number", "A-099");
        desk.page.copies = 4;
        desk.choose("Count up", "{number}");
        let actions = desk.click("Print 4 receipts");
        assert!(text(sent(&actions).1).contains("A-099"));
        desk.page.sent(true);
        assert!(desk.page.unfinished().unwrap().contains("Only 1 of 4"));
        // The second one fails: it is the next one to print.
        let actions = desk.with(|user, page| user.frame(egui::RawInput::default(), page).0);
        assert!(text(sent(&actions).1).contains("A-100"));
        desk.page.sent(false);
        desk.shows(
            "1 of 4 receipts were sent to the printer. The Print button continues with number 2.",
        );
        let actions = desk.click("Print 3 receipts");
        assert!(text(sent(&actions).1).contains("A-100"));
        // Stop takes effect after the one that prints.
        assert!(desk.click("Stop after this one").is_empty());
        desk.page.sent(true);
        desk.shows("Stopped. 1 of 3 receipts");
        assert_eq!(desk.page.values["number"], "A-101");
        assert_eq!(desk.page.copies, 2);
        // Late or repeated answers change nothing.
        desk.page.sent(true);
        assert_eq!(desk.page.values["number"], "A-101");

        // Another printer does not get the rest.
        let actions = desk.click("Print 2 receipts");
        assert_eq!(actions.len(), 1);
        desk.page.sent(true);
        desk.fixture.printer = printer("RP58");
        desk.shows("the printer of this run is not selected any more");
        assert!(desk.page.run.is_none());
        desk.fill("number", "none");
        desk.page.copies = 2;
        desk.shows("The value of number has to end in a number");
    }

    #[test]
    fn a_run_goes_on_while_the_page_is_hidden_and_waits_for_the_printer() {
        let mut desk = Desk::new("hidden");
        desk.page.copies = 2;
        assert_eq!(desk.click("Print 2 receipts").len(), 1);
        desk.page.sent(true);
        let env = desk.fixture.env();
        let busy = PageEnv {
            ready: false,
            ..desk.fixture.env()
        };
        assert_eq!(desk.page.continue_run(&busy), None);
        assert!(desk.page.continue_run(&env).is_some());
        assert_eq!(desk.page.continue_run(&env), None);
        desk.page.sent(true);
        assert!(desk.page.run.is_none());
        // Stop does not wait for a printer that never gets ready.
        desk.page.build(&egui::Context::default(), &env);
        desk.page.run = desk.page.builder.poll().and_then(Result::ok);
        desk.page.run.as_mut().unwrap().stopping = true;
        assert_eq!(desk.page.continue_run(&busy), None);
        assert!(desk.page.run.is_none());
        assert!(desk
            .page
            .message
            .as_ref()
            .unwrap()
            .starts_with("Stopped. 0 of 2"));
    }

    #[test]
    fn numbers_count_up_and_keep_their_zeros() {
        for (value, next) in [
            ("1", "2"),
            ("A-099", "A-100"),
            ("0009", "0010"),
            ("99", "100"),
            ("2026-9", "2026-10"),
        ] {
            assert_eq!(next_number(value).as_deref(), Some(next));
        }
        assert_eq!(next_number("12a"), None);
        assert_eq!(next_number(""), None);
        let long = "9".repeat(40);
        assert_eq!(next_number(&long).unwrap(), format!("1{}", "0".repeat(40)));
    }

    #[test]
    fn a_wifi_password_stays_out_of_the_log() {
        let mut desk = Desk::new("private");
        desk.fill(
            "Text of the design",
            "@qr WIFI:T:WPA;S:Guest;P:{password};;",
        );
        desk.fill("password", "secret");
        let actions = desk.click("Print receipt");
        assert!(sent(&actions).2);
        desk.page.sent(true);
        desk.fill("Text of the design", "Hello");
        assert!(!sent(&desk.click("Print receipt")).2);
    }

    #[test]
    fn missing_characters_are_an_error_until_the_user_allows_them() {
        let mut desk = Desk::new("characters");
        desk.fill("Text of the design", "\u{4F60}");
        desk.shows("Line 1: ");
        assert!(!desk.is_on("Print receipt"));
        desk.click("Print ? for characters the printer does not have");
        desk.shows("Line 1: ");
        assert!(text(&desk.print()).contains('?'));
    }

    #[test]
    fn a_dropped_design_opens_and_other_files_are_refused() {
        let mut desk = Desk::new("drop");
        desk.drop_file("Counter 3.txt", b"Hello\r\nWorld");
        desk.names();
        assert_eq!(
            (desk.page.name.as_str(), desk.page.text.as_str()),
            ("Counter 3", "Hello\nWorld")
        );
        assert!(desk.page.saved.is_empty());
        let actions = desk.drop_file("x.png", b"");
        assert!(matches!(
            actions.as_slice(),
            [PageAction::Toast { ok: false, .. }]
        ));
        desk.drop_file("broken.csv", b"a;b\n");
        desk.shows("The file has only headings and no rows.");
    }

    #[test]
    fn work_in_the_background_ends_with_the_newest_text() {
        let mut desk = Desk::new("worker");
        let env = PageEnv {
            synchronous: false,
            ..desk.fixture.env()
        };
        let ctx = egui::Context::default();
        let page = &mut desk.page;
        for text in ["first", "second", "third"] {
            page.text = text.into();
            page.follow_preview(&ctx, &env);
        }
        while page.rendering.is_some() {
            page.follow_preview(&ctx, &env);
            std::thread::yield_now();
        }
        assert!(text(&page.paper).contains("third"));
    }

    #[test]
    fn everything_can_be_reached_on_a_narrow_page() {
        let mut desk = Desk::new("narrow");
        desk.with(|_, page| assert_nothing_is_cut_off(page));
        // With an error, an open table and a picture line.
        desk.drop_file(
            "a table with a long name.csv",
            b"number;another heading;third\n1;2;3\n",
        );
        desk.page.text += "@image a picture that is not there.png";
        desk.with(|_, page| assert_nothing_is_cut_off(page));
        // With each question.
        for question in [
            Question::Replace,
            Question::Delete("My slip".into()),
            Question::Discard(Design::built_in(1)),
        ] {
            desk.page.question = Some(question);
            desk.with(|_, page| assert_nothing_is_cut_off(page));
            desk.page.question = None;
        }
    }
}
