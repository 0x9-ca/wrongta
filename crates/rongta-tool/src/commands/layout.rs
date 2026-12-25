//! `text`, `barcode`, `qr`, `pdf417` and `image`.
//!
//! Except for `pdf417`, every page is a small receipt template, so that the
//! commands and templates print the same bytes for the same thing.

use std::fmt::Write as _;
use std::io::{self, BufRead, IsTerminal, Read};

use clap::ValueEnum;
use rongta_escpos::qr_content::{self, Contact, WifiSecurity};
use rongta_escpos::receipt::{Data, Options, Template, TemplateError};
use rongta_escpos::{Align, Bitmap, CutMode, EscPos, Pdf417, GS};
use rongta_image::{logo, Fit, ImageOptions, RasterWarning, Rotation};

use crate::cli::{
    AlignArg, BarcodeArgs, BarcodeTextArg, CaptionOptions, CharacterOptions, Cli, ContactArgs,
    DotOptions, EndCut, EndOptions, FontArg, ImageArgs, ImageWidth, PaperOptions, Pdf417Args,
    QrArgs, QrContent, TextArgs, WifiArgs,
};
use crate::delivery::deliver;
use crate::drawing;
use crate::error::Outcome;
use crate::files;
use crate::json::object;
use crate::output::{self, detail, note, warning};
use crate::target::Target;

/// Largest text file. It is some 100 m of paper.
const MAX_TEXT: u64 = 1 << 20;

/// Draw `data`, or send it, as the options say.
pub(super) fn print(cli: &Cli, target: &Target, paper: &PaperOptions, data: &[u8]) -> Outcome {
    if let Some(file) = &paper.preview {
        let page = drawing::draw(data, paper.width_dots())?;
        files::write(file, drawing::png(&page)?)?;
        if !paper.send.diverts() {
            output::document(object! { "bytes" => data.len(), "bytes_sent" => 0u8 });
            if file != "-" {
                note!("nothing was sent");
            }
            return Ok(());
        }
    }
    deliver(cli, target, &paper.send, data, false)
}

pub(crate) fn text(cli: &Cli, target: &Target, args: &TextArgs) -> Outcome {
    args.paper.check()?;
    let text = match &args.file {
        Some(file) => files::read_text(file, MAX_TEXT)?,
        None => args.lines.join("\n"),
    };
    // Otherwise the end of the last line would print an empty one.
    let text = without_last_line_end(&text);
    let mut style = format!("@{} ", name(args.align));
    for (on, directive) in [
        (args.bold, "@bold "),
        (args.underline, "@underline "),
        (args.inverse, "@inverse "),
        (args.font == FontArg::B, "@font b "),
    ] {
        if on {
            style.push_str(directive);
        }
    }
    let (width, height) = args.size;
    let mut page = Page::new();
    page.data.set("text", text);
    page.line(&format!("{style}@size {width}x{height} {{text}}"));
    page.end(&args.end);
    let data = page.build(&args.characters.options(&args.paper))?;
    print(cli, target, &args.paper, &data)
}

/// `text` of a file without the end of its last line.
fn without_last_line_end(text: &str) -> &str {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.strip_suffix('\r').unwrap_or(text)
}

pub(crate) fn barcode(cli: &Cli, target: &Target, args: &BarcodeArgs) -> Outcome {
    args.paper.check()?;
    let text = match args.text {
        BarcodeTextArg::None => "none",
        BarcodeTextArg::Above => "above",
        BarcodeTextArg::Below => "below",
        BarcodeTextArg::Both => "both",
    };
    let build = |width: u8| {
        let mut page = Page::new();
        page.data.set("data", &args.data);
        page.with_captions(
            &args.captions,
            &format!(
                "@barcode {} height={} width={width} text={text} {{data}}",
                name(args.kind),
                args.height
            ),
        );
        page.end(&args.end);
        page.build(&args.paper.options())
    };
    let (width, data) = fitting(args.width, &[3, 2], "--width", build)?;
    output::document(object! { "module_width" => width });
    print(cli, target, &args.paper, &data)
}

pub(crate) fn qr(cli: &Cli, target: &Target, args: &QrArgs) -> Outcome {
    let code = &args.code;
    code.paper.check()?;
    let content = qr_text(&args.content)?;
    let build = |size: u8| {
        let mut page = Page::new();
        page.data.set("data", &content);
        let level = name(code.ec);
        page.with_captions(
            &code.captions,
            &format!("@qr size={size} ec={level} {{data}}"),
        );
        page.end(&code.end);
        page.build(&code.paper.options())
    };
    let (size, data) = fitting(code.size, &[6, 5, 4, 3, 2], "--size", build)?;
    if size < 3 {
        warning!(
            "the squares of the code are only {size} dots wide, and phones have trouble with \
             fewer than 3. Use less text, a lower --ec or wider paper"
        );
    }
    output::document(object! { "size" => size });
    print(cli, target, &code.paper, &data)
}

fn qr_text(content: &QrContent) -> Outcome<String> {
    let text = match content {
        QrContent::Text(args) => {
            return match (&args.data, &args.file) {
                (Some(text), _) => Ok(text.clone()),
                // `echo` and editors end the last line, which is not meant to
                // be part of the code.
                (_, Some(file)) => {
                    Ok(without_last_line_end(&files::read_text(file, MAX_TEXT)?).to_string())
                }
                (None, None) => Err("give a text or --file".into()),
            }
        }
        QrContent::Wifi(args) => {
            let password = wifi_password(args)?;
            let security = match &password {
                None => WifiSecurity::Open,
                Some(password) if args.wep => WifiSecurity::Wep(password),
                Some(password) => WifiSecurity::Wpa(password),
            };
            qr_content::wifi(&args.ssid, security, args.hidden)
        }
        QrContent::Url { address } => qr_content::url(address),
        QrContent::Phone { number } => qr_content::phone(number),
        QrContent::Sms { number, message } => qr_content::sms(number, message),
        QrContent::Email {
            address,
            subject,
            body,
        } => qr_content::email(address, subject, body),
        QrContent::Contact(args) => qr_content::contact(&contact(args)),
    };
    Ok(text.map_err(|e| e.to_string())?)
}

fn contact(args: &ContactArgs) -> Contact<'_> {
    Contact {
        given_name: &args.given_name,
        family_name: &args.family_name,
        organization: &args.organization,
        phone: &args.phone,
        email: &args.email,
        url: &args.url,
    }
}

/// The password of the network, `None` for an open one.
fn wifi_password(args: &WifiArgs) -> Outcome<Option<String>> {
    if !args.password_stdin {
        return Ok(args.password.clone());
    }
    if io::stdin().is_terminal() {
        detail!("Type the password and press Enter. It is shown while you type.");
    }
    let mut line = String::new();
    io::stdin()
        .lock()
        .take(1024)
        .read_line(&mut line)
        .map_err(|e| format!("cannot read the password from stdin: {e}"))?;
    let password = line
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        return Err("there is no password on stdin".into());
    }
    Ok(Some(password.into()))
}

pub(crate) fn pdf417(cli: &Cli, target: &Target, args: &Pdf417Args) -> Outcome {
    args.paper.check()?;
    let width_dots = args.paper.width_dots();
    let build = |module_width: u8| -> Result<Vec<u8>, String> {
        let layout = Pdf417 {
            columns: args.columns.unwrap_or(0),
            module_width,
            row_height: args.row_height,
            ec_level: args.ec,
            truncated: args.truncated,
            ..Pdf417::default()
        };
        if let Some(width) = layout.width().filter(|w| !w.fits(width_dots.into())) {
            return Err(format!(
                "the code needs {} dots, the paper has {width_dots}",
                width.dots()
            ));
        }
        let [low, high] = width_dots.to_le_bytes();
        let mut esc = EscPos::new();
        esc.init()
            .raw(&[GS, b'W', low, high])
            .align(match args.align {
                AlignArg::Left => Align::Left,
                AlignArg::Center => Align::Center,
                AlignArg::Right => Align::Right,
            })
            .pdf417(args.data.as_bytes(), &layout)
            .map_err(|e| e.to_string())?;
        esc.feed(args.end.feed);
        let mode = match args.end.cut {
            EndCut::Partial => Some(CutMode::Partial),
            EndCut::Full => Some(CutMode::Full),
            EndCut::None => None,
        };
        if let Some(mode) = mode {
            esc.feed(3).feed_and_cut(mode, 0);
        }
        esc.init();
        Ok(esc.into_bytes())
    };
    let (_, data) = fitting(Some(args.module_width), &[], "--module-width", build)?;
    print(cli, target, &args.paper, &data)
}

pub(crate) fn image(cli: &Cli, target: &Target, args: &ImageArgs) -> Outcome {
    args.paper.check()?;
    let options = image_options(&args.dots, args.width, args.paper.width_dots())?;
    let picture = dots(&args.image, &options)?;
    output::document(object! {
        "width_dots" => picture.width(),
        "height_dots" => picture.height(),
    });
    let mut page = Page::new();
    page.picture = Some(picture);
    page.with_captions(&args.captions, "@image picture");
    page.end(&args.end);
    let data = page.build(&args.paper.options())?;
    print(cli, target, &args.paper, &data)
}

/// An image file as dots that are worth printing.
pub(super) fn dots(file: &str, options: &ImageOptions) -> Outcome<Bitmap> {
    let raster = logo::convert(&logo::load(file)?, options)
        .map_err(|e| format!("cannot print {file}: {e}"))?;
    match raster.warning() {
        Some(problem @ RasterWarning::Blank) => return Err(format!("{file}: {problem}").into()),
        Some(problem) => warning!("{file}: {problem}"),
        None => {}
    }
    let width = u16::try_from(raster.width()).map_err(|_| "the image is too wide")?;
    Ok(Bitmap::new(width, raster.into_rows()).map_err(|e| e.to_string())?)
}

/// How to convert a picture for paper with `paper` dots.
pub(super) fn image_options(
    dots: &DotOptions,
    width: Option<ImageWidth>,
    paper: u16,
) -> Outcome<ImageOptions> {
    let width = match width {
        Some(ImageWidth::Dots(dots)) if dots > paper => {
            return Err(format!(
                "the picture does not fit: the paper has {paper} dots. The largest that fits is \
                 --width {paper}"
            )
            .into())
        }
        Some(ImageWidth::Dots(dots)) => Some(u32::from(dots)),
        Some(ImageWidth::Percent(share)) => Some(u32::from(paper) * u32::from(share) / 100),
        None => None,
    };
    Ok(ImageOptions {
        fit: width.map_or(Fit::Shrink, Fit::Width),
        invert: dots.invert,
        trim: dots.trim,
        rotate: Rotation::from_degrees(dots.rotate).unwrap_or_default(),
        brightness: dots.brightness,
        contrast: dots.contrast,
        dither: dots.dither,
        ..ImageOptions::for_dots(paper.into())
    })
}

impl PaperOptions {
    fn options(&self) -> Options {
        Options {
            width_dots: self.width_dots(),
            ..Options::default()
        }
    }
}

impl CharacterOptions {
    pub(super) fn options(&self, paper: &PaperOptions) -> Options {
        Options {
            code_page: self.code_page.0,
            replace_missing: self.replace_missing,
            ..paper.options()
        }
    }
}

/// The name of an option value, which is also its name in a template.
fn name(value: impl ValueEnum) -> String {
    value
        .to_possible_value()
        .map(|value| value.get_name().to_string())
        .unwrap_or_default()
}

/// Fewest dots for the thinnest bar or a square of a code. Printers accept a
/// QR code with 1, but nothing can read it.
const SMALLEST: u8 = 2;

/// Build with the `given` size, or with the first of `sizes` that fits. When
/// nothing fits, the error names the largest size of `option` that does.
fn fitting(
    given: Option<u8>,
    sizes: &[u8],
    option: &str,
    build: impl Fn(u8) -> Result<Vec<u8>, String>,
) -> Outcome<(u8, Vec<u8>)> {
    let mut problem = String::new();
    let sizes = given.as_ref().map_or(sizes, std::slice::from_ref);
    for size in sizes {
        match build(*size) {
            Ok(data) => return Ok((*size, data)),
            Err(e) => problem = e,
        }
    }
    let tried = sizes.last().copied().unwrap_or(SMALLEST);
    Err(
        match (SMALLEST..tried).rev().find(|size| build(*size).is_ok()) {
            Some(largest) => format!("{problem}. The largest that fits is {option} {largest}"),
            // Wrong data, or too much for this paper at any size.
            None => problem,
        }
        .into(),
    )
}

/// A page as a receipt template with its values.
struct Page {
    template: String,
    data: Data,
    picture: Option<Bitmap>,
}

impl Page {
    fn new() -> Self {
        Page {
            template: String::new(),
            data: Data::new(),
            picture: None,
        }
    }

    fn line(&mut self, line: &str) {
        self.template.push_str(line);
        self.template.push('\n');
    }

    /// `body` between the texts of `captions`.
    fn with_captions(&mut self, captions: &CaptionOptions, body: &str) {
        self.line(&format!("@{}", name(captions.align)));
        for (field, text, body) in [
            ("above", &captions.above, Some(body)),
            ("below", &captions.below, None),
        ] {
            if let Some(text) = text {
                self.data.set(field, text);
                self.line(&format!("{{{field}}}"));
            }
            if let Some(body) = body {
                self.line(body);
            }
        }
    }

    fn end(&mut self, end: &EndOptions) {
        if end.feed > 0 {
            let _ = writeln!(self.template, "@feed {}", end.feed);
        }
        if end.cut != EndCut::None {
            self.line(&format!("@cut {}", name(end.cut)));
        }
    }

    fn build(&self, options: &Options) -> Result<Vec<u8>, String> {
        let mut image = |_: &str, _| self.picture.clone().ok_or_else(String::new);
        let receipt = Template::parse(&self.template)
            .and_then(|template| template.render(&self.data, options, &mut image))
            .map_err(plain)?;
        for warning in receipt.warnings {
            warning!("{}", plain(warning));
        }
        Ok(receipt.bytes)
    }
}

/// The problem without its place in a template that the user never sees.
fn plain(error: TemplateError) -> String {
    let message = error.message;
    ["@barcode: ", "@qr: "]
        .iter()
        .find_map(|directive| message.strip_prefix(directive))
        .unwrap_or(&message)
        .to_string()
}
