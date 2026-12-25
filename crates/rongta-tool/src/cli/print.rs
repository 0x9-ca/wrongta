//! Options of the commands that lay out what they print.

use clap::builder::{PossibleValuesParser, TypedValueParser};
use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use rongta_escpos::codepage::CodePage;
use rongta_escpos::sheets::Sheet;
use rongta_image::Dither;

use super::{DataSource, SendOptions, NO_PRINTER};
use crate::error::{Failure, Outcome};
use crate::files;

/// The paper, and what can be done instead of printing on it.
#[derive(Args, Debug)]
pub(crate) struct PaperOptions {
    /// Width of the paper in millimetres. The saved settings of the printer are
    /// not used here.
    #[arg(long, value_name = "MM", value_enum, default_value_t = PaperArg::Mm80)]
    pub(crate) paper: PaperArg,
    /// Draw the paper as a PNG picture into this file (overwritten), and send
    /// nothing. The letters look different on real paper.
    #[arg(long, value_name = "FILE", help_heading = NO_PRINTER)]
    pub(crate) preview: Option<String>,
    #[command(flatten)]
    pub(crate) send: SendOptions,
}

impl PaperOptions {
    /// Refuse options that cannot work, before anything is done.
    pub(crate) fn check(&self) -> Outcome {
        self.send.check()?;
        let Some(file) = &self.preview else {
            return Ok(());
        };
        // Each of them says on stdout what it wrote.
        if file == "-" && self.send.diverts() || self.send.output.as_deref() == Some("-") {
            return Err(Failure::usage(
                "`-` for stdout cannot be used when --preview is combined with --output or \
                 --dry-run. Name a file",
            ));
        }
        files::check_binary(file)
    }

    /// Whether nothing may be sent.
    pub(crate) fn diverts(&self) -> bool {
        self.preview.is_some() || self.send.diverts()
    }

    pub(crate) fn width_dots(&self) -> u16 {
        self.paper.width_dots()
    }
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaperArg {
    #[value(name = "58")]
    Mm58,
    #[value(name = "76")]
    Mm76,
    #[value(name = "80")]
    Mm80,
}

impl PaperArg {
    pub(crate) fn width_dots(self) -> u16 {
        match self {
            PaperArg::Mm58 => 384,
            PaperArg::Mm76 => 512,
            PaperArg::Mm80 => 576,
        }
    }
}

/// What follows the last line.
#[derive(Args, Debug)]
pub(crate) struct EndOptions {
    /// Blank lines after the last line (0-50).
    #[arg(long, value_name = "LINES", default_value_t = 0, value_parser = clap::value_parser!(u8).range(..=50))]
    pub(crate) feed: u8,
    /// How to cut the paper, which is fed three lines before. With `none` the
    /// next command continues on the same receipt.
    #[arg(long, value_enum, default_value_t = EndCut::Partial)]
    pub(crate) cut: EndCut,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EndCut {
    Partial,
    Full,
    None,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AlignArg {
    Left,
    Center,
    Right,
}

/// How characters outside ASCII are printed.
#[derive(Args, Debug)]
pub(crate) struct CharacterOptions {
    /// Code page for accents and other characters outside ASCII, e.g.
    /// `windows-1252`. `auto` chooses pages that have them. `test --sheet
    /// codepages` prints all pages. Not tested on the RP332.
    #[arg(long, value_name = "PAGE", default_value = "auto", value_parser = code_page)]
    pub(crate) code_page: CodePageArg,
    /// Print `?` for characters that the printer does not have. Without this
    /// they are an error.
    #[arg(long)]
    pub(crate) replace_missing: bool,
}

/// `None` chooses the page for the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CodePageArg(pub(crate) Option<CodePage>);

fn code_page(name: &str) -> Result<CodePageArg, String> {
    if name.eq_ignore_ascii_case("auto") {
        return Ok(CodePageArg(None));
    }
    CodePage::from_name(name)
        .map(|page| CodePageArg(Some(page)))
        .ok_or_else(|| {
            let names: Vec<&str> = CodePage::ALL.iter().map(|page| page.name()).collect();
            format!("the known pages are auto, {}", names.join(", "))
        })
}

#[derive(Args)]
#[command(group = ArgGroup::new("words").args(["lines", "file"]).required(true))]
pub(crate) struct TextArgs {
    /// The text. Every argument is a line, and long lines are wrapped. Write
    /// `--` before text that starts with a hyphen.
    #[arg(value_name = "TEXT")]
    pub(crate) lines: Vec<String>,
    /// File with the text, or stdin for `-`. UTF-8, or UTF-16 as Windows
    /// PowerShell writes it.
    #[arg(long, value_name = "FILE")]
    pub(crate) file: Option<String>,
    /// Position on the paper.
    #[arg(long, value_enum, default_value_t = AlignArg::Left)]
    pub(crate) align: AlignArg,
    /// Bold letters.
    #[arg(long)]
    pub(crate) bold: bool,
    /// A line under the text.
    #[arg(long)]
    pub(crate) underline: bool,
    /// White on black.
    #[arg(long)]
    pub(crate) inverse: bool,
    /// Width and height of the letters, 1 to 8 times the normal size, e.g.
    /// 2x2 or 1x2.
    #[arg(long, value_name = "WxH", default_value = "1x1", value_parser = letter_size)]
    pub(crate) size: (u8, u8),
    /// `b` is the smaller font.
    #[arg(long, value_enum, default_value_t = FontArg::A)]
    pub(crate) font: FontArg,
    #[command(flatten)]
    pub(crate) characters: CharacterOptions,
    #[command(flatten)]
    pub(crate) end: EndOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FontArg {
    A,
    B,
}

fn letter_size(text: &str) -> Result<(u8, u8), String> {
    let number = |text: &str| text.parse().ok().filter(|n| (1..=8).contains(n));
    text.split_once(['x', 'X'])
        .and_then(|(width, height)| Some((number(width)?, number(height)?)))
        .ok_or_else(|| "write a width and a height from 1 to 8, such as 2x2".into())
}

/// Text around a code or a picture.
#[derive(Args, Debug)]
pub(crate) struct CaptionOptions {
    /// Text to print above it.
    #[arg(long, value_name = "TEXT")]
    pub(crate) above: Option<String>,
    /// Text to print below it.
    #[arg(long, value_name = "TEXT")]
    pub(crate) below: Option<String>,
    /// Position on the paper.
    #[arg(long, value_enum, default_value_t = AlignArg::Center)]
    pub(crate) align: AlignArg,
}

#[derive(Args)]
pub(crate) struct BarcodeArgs {
    /// Kind of barcode.
    #[arg(value_enum)]
    pub(crate) kind: BarcodeArg,
    /// The number or text. A missing check digit of an EAN or UPC number is
    /// added, and a wrong one is an error.
    pub(crate) data: String,
    /// Width of the thinnest bar in dots (2-6). Without it 3, or 2 if that
    /// does not fit.
    #[arg(long, value_name = "DOTS", value_parser = clap::value_parser!(u8).range(2..=6))]
    pub(crate) width: Option<u8>,
    /// Height of the bars in dots (1-255). 8 dots are 1 mm.
    #[arg(long, value_name = "DOTS", default_value_t = 80, value_parser = clap::value_parser!(u8).range(1..))]
    pub(crate) height: u8,
    /// Where to print the number itself.
    #[arg(long, value_enum, default_value_t = BarcodeTextArg::Below)]
    pub(crate) text: BarcodeTextArg,
    #[command(flatten)]
    pub(crate) captions: CaptionOptions,
    #[command(flatten)]
    pub(crate) end: EndOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

/// The names that templates use.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarcodeArg {
    UpcA,
    UpcE,
    Ean13,
    Ean8,
    Code39,
    Itf,
    Codabar,
    Code93,
    Code128,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BarcodeTextArg {
    None,
    Above,
    Below,
    Both,
}

/// The options stand after the kind of content or before it.
#[derive(Args)]
#[command(mut_args(|arg| arg.global(true)))]
pub(crate) struct QrArgs {
    #[command(flatten)]
    pub(crate) code: QrOptions,
    #[command(subcommand)]
    pub(crate) content: QrContent,
}

#[derive(Args)]
#[command(next_help_heading = "Code and paper")]
pub(crate) struct QrOptions {
    /// Dots for every square of the code (1-16). Without it as many as fit, up
    /// to 6. Phones have trouble with fewer than 3.
    #[arg(long, value_name = "DOTS", value_parser = clap::value_parser!(u8).range(1..=16))]
    pub(crate) size: Option<u8>,
    /// Error correction: `l`, `m`, `q` or `h`. A higher level survives more
    /// damage and needs more room.
    #[arg(long, value_name = "LEVEL", value_enum, default_value_t = QrLevelArg::M)]
    pub(crate) ec: QrLevelArg,
    #[command(flatten)]
    pub(crate) captions: CaptionOptions,
    #[command(flatten)]
    pub(crate) end: EndOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum QrLevelArg {
    L,
    M,
    Q,
    H,
}

#[derive(Subcommand)]
pub(crate) enum QrContent {
    /// Any text, as it is.
    Text(QrTextArgs),
    /// Join a Wi-Fi network. The code contains the password, and everybody who
    /// sees the paper can read it.
    Wifi(WifiArgs),
    /// Open a web page.
    Url {
        /// The address with https:// or http://.
        address: String,
    },
    /// Call a phone number.
    Phone { number: String },
    /// Write a text message.
    Sms {
        number: String,
        #[arg(default_value = "")]
        message: String,
    },
    /// Write an e-mail.
    Email {
        address: String,
        #[arg(long, default_value = "")]
        subject: String,
        #[arg(long, default_value = "")]
        body: String,
    },
    /// Save a contact.
    Contact(ContactArgs),
}

#[derive(Args)]
#[command(group = ArgGroup::new("content").args(["data", "file"]).required(true))]
pub(crate) struct QrTextArgs {
    #[arg(value_name = "TEXT")]
    pub(crate) data: Option<String>,
    /// File with the text, or stdin for `-`. The end of its last line is left
    /// out.
    #[arg(long, value_name = "FILE")]
    pub(crate) file: Option<String>,
}

#[derive(Args)]
#[command(group = ArgGroup::new("access").args(["password", "password_stdin", "open"]).required(true))]
pub(crate) struct WifiArgs {
    /// Name of the network.
    #[arg(value_name = "NAME")]
    pub(crate) ssid: String,
    /// The password. Other programs of this PC can see it while the command
    /// runs, and the shell may keep it in its history. --password-stdin avoids
    /// both. Write --password=PASSWORD when it starts with a hyphen.
    #[arg(long)]
    pub(crate) password: Option<String>,
    /// Read the password from the first line of stdin.
    #[arg(long)]
    pub(crate) password_stdin: bool,
    /// The network has no password.
    #[arg(long)]
    pub(crate) open: bool,
    /// The network uses the outdated WEP.
    #[arg(long, conflicts_with = "open")]
    pub(crate) wep: bool,
    /// The network does not announce its name.
    #[arg(long)]
    pub(crate) hidden: bool,
}

#[derive(Args)]
pub(crate) struct ContactArgs {
    #[arg(long, value_name = "NAME", default_value = "")]
    pub(crate) given_name: String,
    #[arg(long, value_name = "NAME", default_value = "")]
    pub(crate) family_name: String,
    #[arg(long, value_name = "NAME", default_value = "")]
    pub(crate) organization: String,
    #[arg(long, value_name = "NUMBER", default_value = "")]
    pub(crate) phone: String,
    #[arg(long, value_name = "ADDRESS", default_value = "")]
    pub(crate) email: String,
    #[arg(long, value_name = "ADDRESS", default_value = "")]
    pub(crate) url: String,
}

#[derive(Args)]
pub(crate) struct Pdf417Args {
    /// The text in the code.
    pub(crate) data: String,
    /// Data columns (1-30). Without it the printer decides, and this program
    /// cannot tell whether the code fits.
    #[arg(long, value_parser = clap::value_parser!(u8).range(1..=30))]
    pub(crate) columns: Option<u8>,
    /// Width of the thinnest bar in dots (2-8).
    #[arg(long, value_name = "DOTS", default_value_t = 3, value_parser = clap::value_parser!(u8).range(2..=8))]
    pub(crate) module_width: u8,
    /// Height of a row as a multiple of the module width (2-8).
    #[arg(long, value_name = "TIMES", default_value_t = 3, value_parser = clap::value_parser!(u8).range(2..=8))]
    pub(crate) row_height: u8,
    /// Error correction (0-8).
    #[arg(long, value_name = "LEVEL", default_value_t = 2, value_parser = clap::value_parser!(u8).range(..=8))]
    pub(crate) ec: u8,
    /// Leave out the right edge of the code.
    #[arg(long)]
    pub(crate) truncated: bool,
    /// Position on the paper.
    #[arg(long, value_enum, default_value_t = AlignArg::Center)]
    pub(crate) align: AlignArg,
    #[command(flatten)]
    pub(crate) end: EndOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

#[derive(Args)]
pub(crate) struct ImageArgs {
    /// A PNG, JPEG or BMP file.
    #[arg(value_name = "FILE")]
    pub(crate) image: String,
    #[command(flatten)]
    pub(crate) dots: DotOptions,
    /// Width on paper in dots, or as a share of the paper, e.g. 50%. Without it
    /// one dot for every pixel, scaled down if the paper is too narrow.
    #[arg(long, value_name = "DOTS|N%", value_parser = image_width)]
    pub(crate) width: Option<ImageWidth>,
    #[command(flatten)]
    pub(crate) captions: CaptionOptions,
    #[command(flatten)]
    pub(crate) end: EndOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

/// How a picture becomes black and white dots.
#[derive(Args, Debug)]
pub(crate) struct DotOptions {
    /// How shades become dots: `threshold` for logos and drawings,
    /// `floyd-steinberg`, `atkinson` or `ordered` for photos. `threshold:100`
    /// prints less than `threshold` (128), `threshold:200` more.
    #[arg(long, value_name = "METHOD", default_value = "threshold")]
    pub(crate) dither: Dither,
    /// Turn the picture clockwise.
    #[arg(long, value_name = "DEGREES", default_value = "0", value_parser = PossibleValuesParser::new(["0", "90", "180", "270"]).map(|n| n.parse::<u32>().unwrap_or(0)))]
    pub(crate) rotate: u32,
    /// Lighter or darker, -100 (dark) to 100 (light).
    #[arg(long, value_name = "N", default_value_t = 0, allow_negative_numbers = true, value_parser = clap::value_parser!(i32).range(-100..=100))]
    pub(crate) brightness: i32,
    /// Contrast, -100 to 100.
    #[arg(long, value_name = "N", default_value_t = 0, allow_negative_numbers = true, value_parser = clap::value_parser!(i32).range(-100..=100))]
    pub(crate) contrast: i32,
    /// Swap dark and light, e.g. for a white logo.
    #[arg(long)]
    pub(crate) invert: bool,
    /// Cut off white margins.
    #[arg(long)]
    pub(crate) trim: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageWidth {
    Dots(u16),
    Percent(u8),
}

pub(super) fn image_width(text: &str) -> Result<ImageWidth, String> {
    let width = match text.strip_suffix('%') {
        Some(share) => share
            .parse()
            .ok()
            .filter(|n| (1..=100).contains(n))
            .map(ImageWidth::Percent),
        None => text.parse().ok().filter(|n| *n > 0).map(ImageWidth::Dots),
    };
    width.ok_or_else(|| "write a number of dots, or 1% to 100%".into())
}

#[derive(Args)]
pub(crate) struct PrintArgs {
    /// The template, or stdin for `-`.
    #[arg(value_name = "TEMPLATE")]
    pub(crate) template: String,
    /// File with the values: .json or .csv, or stdin for `-`. A JSON object is
    /// one receipt, and its arrays are the lists of the template. A JSON array
    /// of objects and a table with headings in the first row give a receipt
    /// for every entry.
    #[arg(long, value_name = "FILE")]
    pub(crate) data: Option<String>,
    /// A value for the template. Goes before the one in the file, and can be
    /// given several times.
    #[arg(long, value_name = "NAME=VALUE", value_parser = name_and_value)]
    pub(crate) set: Vec<(String, String)>,
    /// Print only these rows of the file, counted from 1 without the
    /// headings, e.g. 5, 5-20 or 5-. At most 500 receipts are printed in one
    /// run.
    #[arg(long, value_name = "FROM-TO", value_parser = row_range)]
    pub(crate) rows: Option<RowRange>,
    /// Print nothing for a name without a value instead of stopping.
    #[arg(long)]
    pub(crate) allow_missing: bool,
    /// Print several receipts without asking.
    #[arg(long)]
    pub(crate) yes: bool,
    /// Print a template that opens the cash drawer without asking.
    #[arg(long)]
    pub(crate) allow_drawer: bool,
    #[command(flatten)]
    pub(crate) characters: CharacterOptions,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

fn name_and_value(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((name, value)) if !name.trim().is_empty() => {
            Ok((name.trim().to_string(), value.to_string()))
        }
        _ => Err("write a name and a value, such as table=4".into()),
    }
}

/// Rows of a file, counted from 1. Without an end, all that follow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RowRange {
    pub(crate) from: usize,
    pub(crate) to: Option<usize>,
}

fn row_range(text: &str) -> Result<RowRange, String> {
    let number = |text: &str| text.trim().parse::<usize>().ok().filter(|n| *n > 0);
    let range = match text.split_once('-') {
        None => number(text).map(|row| (row, Some(row))),
        Some((from, "")) => number(from).map(|from| (from, None)),
        Some((from, to)) => number(from)
            .zip(number(to))
            .map(|(from, to)| (from, Some(to))),
    };
    range
        .filter(|(from, to)| to.is_none_or(|to| *from <= to))
        .map(|(from, to)| RowRange { from, to })
        .ok_or_else(|| "write a row or a range from 1 on, such as 5, 5-20 or 5-".into())
}

#[derive(Args)]
pub(crate) struct TestArgs {
    /// Print this test sheet instead of the short receipt. --list-sheets says
    /// what each one shows.
    #[arg(long, value_name = "NAME", value_parser = sheet)]
    pub(crate) sheet: Option<Sheet>,
    /// List the test sheets and how much paper they need, and print nothing.
    #[arg(long, conflicts_with = "sheet")]
    pub(crate) list_sheets: bool,
    /// Print the characters of the code page with this number (0-255), as
    /// `ESC t` selects it.
    #[arg(long, value_name = "NUMBER", conflicts_with_all = ["sheet", "list_sheets"])]
    pub(crate) code_page: Option<u8>,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

fn sheet(name: &str) -> Result<Sheet, String> {
    Sheet::from_id(name).ok_or_else(|| {
        let names = Sheet::ALL.map(Sheet::id);
        format!("the sheets are {}", names.join(", "))
    })
}

#[derive(Args)]
pub(crate) struct NameSlipArgs {
    /// The name to print. Without it the identity of the printer, as `list`
    /// shows it.
    #[arg(long)]
    pub(crate) name: Option<String>,
    #[command(flatten)]
    pub(crate) paper: PaperOptions,
}

#[derive(Args)]
pub(crate) struct RenderArgs {
    #[command(flatten)]
    pub(crate) source: DataSource,
    #[command(flatten)]
    pub(crate) form: RenderForm,
    /// Width of the paper in millimetres.
    #[arg(long, value_name = "MM", value_enum, default_value_t = PaperArg::Mm80)]
    pub(crate) paper: PaperArg,
}

#[derive(Args)]
#[group(required = true, multiple = true)]
pub(crate) struct RenderForm {
    /// Write a PNG picture to this file (overwritten), or to stdout for `-`.
    #[arg(long, value_name = "FILE")]
    pub(crate) output: Option<String>,
    /// Print the receipt as text. Pictures and codes are named in brackets.
    #[arg(long)]
    pub(crate) text: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, Command};
    use rongta_escpos::receipt::Template;

    #[test]
    fn options_of_a_qr_code_stand_before_or_after_the_content() {
        for args in [
            &[
                "qr",
                "--size",
                "4",
                "--ec",
                "h",
                "url",
                "https://example.com",
            ][..],
            &[
                "qr",
                "url",
                "https://example.com",
                "--size",
                "4",
                "--ec",
                "h",
            ],
        ] {
            let cli = parse(args).unwrap();
            let Command::Qr(qr) = cli.command else {
                panic!("not a QR code")
            };
            assert_eq!((qr.code.size, qr.code.ec), (Some(4), QrLevelArg::H));
        }
        assert!(parse(&["qr"]).is_err());
        assert!(parse(&["qr", "wifi", "Cafe"]).is_err());
        assert!(parse(&["qr", "wifi", "Cafe", "--open", "--password", "x"]).is_err());
        assert!(parse(&["qr", "wifi", "Cafe", "--open"]).is_ok());
    }

    #[test]
    fn values_are_checked() {
        for (good, bad) in [
            (
                &["text", "x", "--size", "2x8"][..],
                &["text", "x", "--size", "2x9"][..],
            ),
            (
                &["text", "x", "--size", "1X1"],
                &["text", "x", "--size", "2"],
            ),
            (
                &["text", "x", "--code-page", "PC858"],
                &["text", "x", "--code-page", "latin"],
            ),
            (&["text", "x"], &["text"]),
            (&["text", "--file", "-"], &["text", "x", "--file", "-"]),
            (
                &["image", "x", "--width", "50%", "--brightness", "-10"],
                &["image", "x", "--width", "101%"],
            ),
            (
                &["image", "x", "--width", "9"],
                &["image", "x", "--width", "0"],
            ),
            (
                &["image", "x", "--rotate", "90"],
                &["image", "x", "--rotate", "45"],
            ),
            (&["test", "--sheet", "ruler"], &["test", "--sheet", "rule"]),
            (
                &["test", "--list-sheets"],
                &["test", "--list-sheets", "--sheet", "ruler"],
            ),
            (&["render", "x", "--text"], &["render", "x"]),
            (
                &["render", "--hex", "0a", "--output", "x"],
                &["render", "--text"],
            ),
        ] {
            assert!(parse(good).is_ok(), "{good:?}");
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rows_are_a_number_or_a_range() {
        for (text, from, to) in [
            ("5", 5, Some(5)),
            ("5-20", 5, Some(20)),
            ("5-", 5, None),
            ("3 - 3", 3, Some(3)),
        ] {
            assert_eq!(row_range(text), Ok(RowRange { from, to }), "{text}");
        }
        for bad in ["", "0", "-5", "5-4", "a", "1-2-3", "0-"] {
            assert!(row_range(bad).is_err(), "{bad}");
        }
    }

    /// The barcode names go into a template.
    #[test]
    fn templates_know_every_barcode_name() {
        for kind in BarcodeArg::value_variants() {
            let name = kind.to_possible_value().unwrap();
            let line = format!("@barcode {} 1", name.get_name());
            assert!(Template::parse(&line).is_ok(), "{line}");
        }
    }
}
