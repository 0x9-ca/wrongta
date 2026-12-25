//! Print a barcode, a QR code or a PDF417 code, with text around it.
//!
//! The printer reports no error for a code it cannot print: it feeds paper or
//! prints nothing. So everything that can be known beforehand is checked
//! here, the check digit, the characters and the size on the paper.

use eframe::egui;
use egui::RichText;
use rongta_escpos::qr_content::{self, Contact, ContentError, WifiSecurity};
use rongta_escpos::{
    barcode_width, code128_auto, largest_barcode_width, largest_qr_module, qr_width, Align,
    BarcodeKind, BarcodeText, BarcodeTextFont, BarcodeTextPosition, EscPos, EscPosError, Pdf417,
    QrErrorCorrection, SymbolWidth, BARCODE_MAX_WIDTH, BARCODE_MIN_WIDTH, QR_MAX_MODULE,
};

use super::preview::Preview;
use super::text::{align_choice, begin, problem_ui, push_text, Ending};
use super::{choice, labelled, main_button, send_button, split, PageAction, PageEnv};

/// Phones have trouble with a QR code whose modules are smaller than this.
const SMALLEST_EASY_MODULE: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Symbol {
    Barcode,
    Qr,
    Pdf417,
}

pub(crate) struct CodesPage {
    symbol: Symbol,
    barcode: BarcodeForm,
    qr: QrForm,
    pdf417: Pdf417Form,
    align: Align,
    above: String,
    above_large: bool,
    below: String,
    ending: Ending,
    preview: Preview,
}

impl Default for CodesPage {
    fn default() -> Self {
        CodesPage {
            symbol: Symbol::Barcode,
            barcode: BarcodeForm::default(),
            qr: QrForm::default(),
            pdf417: Pdf417Form::default(),
            align: Align::Center,
            above: String::new(),
            above_large: true,
            below: String::new(),
            ending: Ending::default(),
            preview: Preview::default(),
        }
    }
}

impl CodesPage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        let mut actions = Vec::new();
        split(
            ui,
            "codes",
            self,
            |ui, page| page.controls(ui, env, &mut actions),
            |ui, page| match page.bytes(env.width_dots) {
                Ok(data) => page.preview.show(ui, &data, env.width_dots),
                Err(_) => {
                    ui.label("The preview appears as soon as the code can be printed.");
                }
            },
        );
        actions
    }

    fn controls(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        let paper = env.width_dots;
        ui.heading("Print a code");
        ui.horizontal_wrapped(|ui| {
            for (symbol, name) in [
                (Symbol::Barcode, "Barcode"),
                (Symbol::Qr, "QR code"),
                (Symbol::Pdf417, "PDF417"),
            ] {
                ui.selectable_value(&mut self.symbol, symbol, name);
            }
        });
        ui.add_space(4.0);
        let label = match self.symbol {
            Symbol::Barcode => {
                self.barcode.ui(ui, paper);
                "Print barcode"
            }
            Symbol::Qr => {
                self.qr.ui(ui, paper);
                "Print QR code"
            }
            Symbol::Pdf417 => {
                self.pdf417.ui(ui, paper);
                "Print PDF417 code"
            }
        };
        ui.add_space(8.0);
        let lines = |ui: &mut egui::Ui, name: &str, text: &mut String| {
            let name = ui.label(name).id;
            ui.add(
                egui::TextEdit::multiline(text)
                    .desired_rows(1)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(name);
        };
        lines(ui, "Text above the code (optional)", &mut self.above);
        ui.checkbox(&mut self.above_large, "Large letters above the code");
        lines(ui, "Text below the code (optional)", &mut self.below);
        ui.horizontal_wrapped(|ui| align_choice(ui, &mut self.align));
        self.ending.ui(ui);

        let bytes = self.bytes(paper);
        let problem = bytes.as_ref().err().map(String::as_str);
        if let Some(problem) = problem {
            problem_ui(ui, problem);
            if self.symbol == Symbol::Barcode {
                self.barcode.fix_ui(ui);
            }
        }
        let button = main_button(ui, label);
        if send_button(ui, env, button, problem) {
            if let Ok(data) = bytes {
                actions.push(PageAction::Send {
                    label: label.into(),
                    data,
                    private: self.is_private(),
                });
            }
        }
        ui.label(
            RichText::new(match self.symbol {
                Symbol::Pdf417 => {
                    "Rongta does not say that the RP332 can print PDF417, and it has not been \
                     tested. Print one and scan it before you rely on it."
                }
                _ => {
                    "Codes have not been tested on the RP332. Print one and scan it before you \
                     rely on it."
                }
            })
            .weak(),
        );
    }

    /// The print holds a password, so its bytes stay out of the log.
    fn is_private(&self) -> bool {
        self.symbol == Symbol::Qr && self.qr.is_private()
    }

    /// The whole print, or why there is none.
    fn bytes(&self, paper: u16) -> Result<Vec<u8>, String> {
        let mut esc = begin(paper);
        esc.align(self.align);
        if !self.above.trim().is_empty() {
            let size = if self.above_large { 2 } else { 1 };
            esc.size(size, size);
            push_text(&mut esc, &self.above).map_err(|e| format!("Text above the code: {e}"))?;
            esc.size(1, 1);
        }
        match self.symbol {
            Symbol::Barcode => self.barcode.append(&mut esc, paper)?,
            Symbol::Qr => self.qr.append(&mut esc, paper)?,
            Symbol::Pdf417 => self.pdf417.append(&mut esc, paper)?,
        }
        if !self.below.trim().is_empty() {
            push_text(&mut esc, &self.below).map_err(|e| format!("Text below the code: {e}"))?;
        }
        Ok(self.ending.finish(esc))
    }
}

/// Millimetres for a number of dots at 203 dpi, rounded up.
fn mm(dots: u32) -> u32 {
    dots.div_ceil(8)
}

/// Refuse a code that is wider than the paper.
fn check_fit(what: &str, width: SymbolWidth, paper: u16, change: &str) -> Result<(), String> {
    if width.fits(paper.into()) {
        return Ok(());
    }
    Err(format!(
        "The {what} would be {} mm wide, but the paper has room for {} mm. {change}",
        mm(width.dots()),
        u32::from(paper) / 8,
    ))
}

/// Shows how much of the paper the code takes, and a button that sets the
/// largest size that fits.
fn size_ui(ui: &mut egui::Ui, width: SymbolWidth, paper: u16, size: &mut u8, largest: Option<u8>) {
    ui.horizontal_wrapped(|ui| {
        ui.label(format!(
            "{} of {} mm",
            mm(width.dots()),
            u32::from(paper) / 8
        ));
        if let Some(largest) = largest.filter(|n| n != size) {
            if ui.button("Use the largest size that fits").clicked() {
                *size = largest;
            }
        }
    });
}

/// A one-line field with its name in front, or above it in a narrow area.
fn field(ui: &mut egui::Ui, name: &str, edit: egui::TextEdit<'_>) {
    const NAME_WIDTH: f32 = 130.0;
    let edit = edit.desired_width(f32::INFINITY);
    if ui.available_width() < 3.0 * NAME_WIDTH {
        let name = ui.label(name).id;
        ui.add(edit).labelled_by(name);
        return;
    }
    ui.horizontal(|ui| {
        let start = ui.cursor().min.x;
        let label = ui.label(name).id;
        ui.add_space((start + NAME_WIDTH - ui.cursor().min.x).max(0.0));
        ui.add(edit).labelled_by(label);
    });
}

fn line_field(ui: &mut egui::Ui, name: &str, text: &mut String) {
    field(ui, name, egui::TextEdit::singleline(text));
}

/// A message of the library with a capital letter and a full stop.
fn sentence(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).chain(['.']).collect()
}

/// An error of the command builder in the words of this page.
fn explain(error: &EscPosError) -> String {
    match error {
        EscPosError::InvalidBarcode { reason, .. } => sentence(reason),
        EscPosError::WrongCheckDigit {
            expected, found, ..
        } => format!(
            "The last digit is the check digit. For this number it must be {expected}, not \
             {found}. Compare the number with the original, any of its digits may be wrong."
        ),
        EscPosError::TooLong { len, max, .. } => {
            format!("This is too much data: {len} characters, at most {max} fit.")
        }
        e => format!("This cannot be printed: {e}."),
    }
}

// -- Barcode ----------------------------------------------------------------

/// A kind of barcode with its name, a valid example and what it can hold.
struct BarcodeInfo {
    kind: BarcodeKind,
    name: &'static str,
    example: &'static str,
    help: &'static str,
}

const BARCODES: [BarcodeInfo; 9] = [
    BarcodeInfo {
        kind: BarcodeKind::Code128,
        name: "Code 128",
        example: "No.123456",
        help: "Letters, digits and signs without accents. Good for numbers of your own.",
    },
    BarcodeInfo {
        kind: BarcodeKind::Ean13,
        name: "EAN-13",
        example: "400638133393",
        help: "The number on goods in most countries: 12 digits, the 13th is worked out.",
    },
    BarcodeInfo {
        kind: BarcodeKind::Ean8,
        name: "EAN-8",
        example: "9638507",
        help: "The short number for small goods: 7 digits, the 8th is worked out.",
    },
    BarcodeInfo {
        kind: BarcodeKind::UpcA,
        name: "UPC-A",
        example: "03600029145",
        help: "The number on goods in North America: 11 digits, the 12th is worked out.",
    },
    BarcodeInfo {
        kind: BarcodeKind::UpcE,
        name: "UPC-E",
        example: "0123456",
        help: "The short form of UPC-A: 0 and 6 digits, the 8th is worked out. A UPC-A number \
               with enough zeros works too.",
    },
    BarcodeInfo {
        kind: BarcodeKind::Code39,
        name: "Code 39",
        example: "ABC-1234",
        help: "Capital letters, digits, space and $ % + - . /",
    },
    BarcodeInfo {
        kind: BarcodeKind::Code93,
        name: "Code 93",
        example: "ABC-1234",
        help: "Letters, digits and signs without accents.",
    },
    BarcodeInfo {
        kind: BarcodeKind::Itf,
        name: "ITF (2 of 5)",
        example: "12345678",
        help: "An even number of digits. Put a 0 in front of an odd one.",
    },
    BarcodeInfo {
        kind: BarcodeKind::Codabar,
        name: "Codabar",
        example: "A123456A",
        help: "Digits and - $ : / . + between two letters from A to D.",
    },
];

struct BarcodeForm {
    kind: BarcodeKind,
    data: String,
    /// CODE128 data with the code sets written out, `{B` and so on.
    code_sets: bool,
    height: u8,
    width: u8,
    text: BarcodeTextPosition,
    small_text: bool,
}

impl Default for BarcodeForm {
    fn default() -> Self {
        BarcodeForm {
            kind: BARCODES[0].kind,
            data: BARCODES[0].example.into(),
            code_sets: false,
            height: 80,
            width: 3,
            text: BarcodeTextPosition::Below,
            small_text: false,
        }
    }
}

impl BarcodeForm {
    fn info(&self) -> &'static BarcodeInfo {
        let known = BARCODES.iter().find(|b| b.kind == self.kind);
        known.unwrap_or(&BARCODES[0])
    }

    fn ui(&mut self, ui: &mut egui::Ui, paper: u16) {
        let before = self.info();
        let kinds: Vec<_> = BARCODES.iter().map(|b| (b.kind, b.name)).collect();
        ui.horizontal_wrapped(|ui| {
            choice(ui, "Kind", &mut self.kind, &kinds);
        });
        let info = self.info();
        // Data of the user's own stays, an example makes way for the next.
        if self.kind != before.kind && [before.example, ""].contains(&self.data.trim()) {
            self.data = info.example.into();
        }
        line_field(ui, "Data", &mut self.data);
        ui.label(RichText::new(info.help).weak());
        if self.kind == BarcodeKind::Code128 {
            ui.checkbox(&mut self.code_sets, "The data names its code sets")
                .on_hover_text(
                    "For data such as {BNo.{C123456, where {A, {B and {C choose the code set and \
                     {1 is FNC1. Otherwise every character is printed as it stands, and long \
                     numbers are packed to save space.",
                );
        }
        let data = self.resolved();
        if let Ok(full) = &data {
            if self.has_check_digit() && full.len() > self.digits().len() {
                ui.label(format!("With its check digit: {full}"));
            }
        }
        ui.horizontal_wrapped(|ui| {
            choice(
                ui,
                "Readable text",
                &mut self.text,
                &[
                    (BarcodeTextPosition::Below, "Below"),
                    (BarcodeTextPosition::Above, "Above"),
                    (BarcodeTextPosition::AboveAndBelow, "Above and below"),
                    (BarcodeTextPosition::None, "None"),
                ],
            );
            ui.add_enabled_ui(self.text != BarcodeTextPosition::None, |ui| {
                ui.checkbox(&mut self.small_text, "Small");
            });
        });
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Height", |ui| {
                let height = egui::DragValue::new(&mut self.height)
                    .range(16..=255)
                    .suffix(" dots");
                ui.add(height).on_hover_text("8 dots are 1 mm")
            });
            labelled(ui, "Bar width", |ui| {
                let range = BARCODE_MIN_WIDTH..=BARCODE_MAX_WIDTH;
                ui.add(egui::Slider::new(&mut self.width, range))
            });
        });
        if let Ok(data) = &data {
            let data = data.as_bytes();
            if let Ok(width) = barcode_width(self.kind, data, self.width) {
                let largest = largest_barcode_width(self.kind, data, paper.into());
                size_ui(
                    ui,
                    width,
                    paper,
                    &mut self.width,
                    largest.unwrap_or_default(),
                );
            }
        }
    }

    /// Buttons that put wrong data right, for under its explanation.
    fn fix_ui(&mut self, ui: &mut egui::Ui) {
        let example = self.info().example;
        ui.horizontal_wrapped(|ui| match self.resolved() {
            Err(EscPosError::WrongCheckDigit { expected, .. }) => {
                let text = format!("Change the last digit to {expected}");
                if ui.button(text).clicked() {
                    self.data = self.digits();
                    self.data.pop();
                    self.data.push(expected);
                }
            }
            Err(_) => {
                let text = format!("Use the example {example}");
                if ui.button(text).clicked() {
                    self.data = example.into();
                    self.code_sets = false;
                }
            }
            Ok(_) => {}
        });
    }

    fn has_check_digit(&self) -> bool {
        use BarcodeKind::{Ean13, Ean8, UpcA, UpcE};
        matches!(self.kind, Ean13 | Ean8 | UpcA | UpcE)
    }

    /// The data without the spaces and dashes with which numbers are often
    /// written. Other kinds of barcode can hold these.
    fn digits(&self) -> String {
        if self.has_check_digit() || self.kind == BarcodeKind::Itf {
            let separator = |c: char| c.is_whitespace() || c == '-';
            self.data.chars().filter(|c| !separator(*c)).collect()
        } else {
            self.data.clone()
        }
    }

    /// The data as the builder takes it, with its check digit.
    fn resolved(&self) -> Result<String, EscPosError> {
        let data = self.digits();
        if self.kind == BarcodeKind::Code128 && !self.code_sets {
            return code128_auto(&data);
        }
        self.kind.with_check_digit(&data)
    }

    fn append(&self, esc: &mut EscPos, paper: u16) -> Result<(), String> {
        if self.data.trim().is_empty() {
            return Err("Type the data of the barcode.".into());
        }
        let data = self.resolved().map_err(|e| match (self.kind, &e) {
            (BarcodeKind::Code128 | BarcodeKind::Code93, EscPosError::InvalidBarcode { .. })
                if !self.code_sets && !self.data.is_ascii() =>
            {
                format!(
                    "{} cannot hold letters with accents or other special characters. Leave them \
                     out, or use a QR code.",
                    self.info().name
                )
            }
            _ => explain(&e),
        })?;
        let data = data.as_bytes();
        let width = |module| barcode_width(self.kind, data, module).map_err(|e| explain(&e));
        check_fit(
            "barcode",
            width(BARCODE_MIN_WIDTH)?,
            paper,
            "Even the smallest size does not fit. Use less data, or a QR code.",
        )?;
        check_fit(
            "barcode",
            width(self.width)?,
            paper,
            "Use a smaller bar width.",
        )?;
        esc.barcode_text(BarcodeText {
            position: self.text,
            font: if self.small_text {
                BarcodeTextFont::B
            } else {
                BarcodeTextFont::A
            },
        });
        esc.barcode(self.kind, data, self.height, self.width)
            .map_err(|e| explain(&e))?;
        Ok(())
    }
}

// -- QR code ----------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QrContent {
    Web,
    Text,
    Wifi,
    Phone,
    Email,
    Sms,
    Contact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encryption {
    Wpa,
    Wep,
    None,
}

struct QrForm {
    content: QrContent,
    web: String,
    text: String,
    network: String,
    encryption: Encryption,
    password: String,
    show_password: bool,
    hidden: bool,
    phone: String,
    address: String,
    subject: String,
    mail: String,
    sms_number: String,
    message: String,
    contact: ContactForm,
    module: u8,
    level: QrErrorCorrection,
}

#[derive(Default)]
struct ContactForm {
    given_name: String,
    family_name: String,
    organization: String,
    phone: String,
    email: String,
    url: String,
}

impl Default for QrForm {
    fn default() -> Self {
        QrForm {
            content: QrContent::Web,
            web: "https://github.com/0x9-ca/wrongta".into(),
            text: String::new(),
            network: String::new(),
            encryption: Encryption::Wpa,
            password: String::new(),
            show_password: false,
            hidden: false,
            phone: String::new(),
            address: String::new(),
            subject: String::new(),
            mail: String::new(),
            sms_number: String::new(),
            message: String::new(),
            contact: ContactForm::default(),
            module: 6,
            level: QrErrorCorrection::Medium,
        }
    }
}

impl QrForm {
    fn ui(&mut self, ui: &mut egui::Ui, paper: u16) {
        ui.horizontal_wrapped(|ui| {
            choice(
                ui,
                "What the code does",
                &mut self.content,
                &[
                    (QrContent::Web, "Open a web page"),
                    (QrContent::Wifi, "Join a Wi-Fi network"),
                    (QrContent::Phone, "Call a phone number"),
                    (QrContent::Sms, "Write a text message"),
                    (QrContent::Email, "Write an e-mail"),
                    (QrContent::Contact, "Save a contact"),
                    (QrContent::Text, "Show a text"),
                ],
            );
        });
        self.content_ui(ui);
        ui.horizontal_wrapped(|ui| {
            choice(
                ui,
                "Damage protection",
                &mut self.level,
                &[
                    (QrErrorCorrection::Low, "L, low"),
                    (QrErrorCorrection::Medium, "M, medium"),
                    (QrErrorCorrection::Quartile, "Q, high"),
                    (QrErrorCorrection::High, "H, highest"),
                ],
            )
            .on_hover_text(
                "How much of the code may be dirty or torn: about 7, 15, 25 or 30 percent. More \
                 protection makes the code larger.",
            );
            labelled(ui, "Size", |ui| {
                ui.add(egui::Slider::new(&mut self.module, 1..=QR_MAX_MODULE))
            });
        });
        if let Ok(data) = self.data() {
            let data = data.as_bytes();
            if let Ok(width) = qr_width(data, self.module, self.level) {
                let largest = largest_qr_module(data, self.level, paper.into());
                let largest = largest.unwrap_or_default();
                size_ui(ui, width, paper, &mut self.module, largest);
            }
        }
        if self.module < SMALLEST_EASY_MODULE {
            ui.label("Phones may have trouble with a code this small. Size 3 or more is better.");
        }
    }

    fn content_ui(&mut self, ui: &mut egui::Ui) {
        let hint = |ui: &mut egui::Ui, text: &str| ui.label(RichText::new(text).weak());
        match self.content {
            QrContent::Web => {
                line_field(ui, "Web address", &mut self.web);
                let typed = self.web.trim();
                if !typed.is_empty() && !typed.contains("://") {
                    if ui.button("Add https:// in front").clicked() {
                        self.web = format!("https://{typed}");
                    }
                } else if let Some(written) = self.data().ok().filter(|d| *d != typed) {
                    hint(ui, &format!("Written as {written}"));
                }
            }
            QrContent::Text => {
                let name = ui.label("Text in the code").id;
                ui.add(
                    egui::TextEdit::multiline(&mut self.text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                )
                .labelled_by(name);
            }
            QrContent::Wifi => {
                line_field(ui, "Network name", &mut self.network);
                ui.horizontal_wrapped(|ui| {
                    choice(
                        ui,
                        "Encryption",
                        &mut self.encryption,
                        &[
                            (Encryption::Wpa, "WPA, WPA2 or WPA3"),
                            (Encryption::Wep, "WEP (outdated)"),
                            (Encryption::None, "None"),
                        ],
                    );
                    ui.checkbox(&mut self.hidden, "Hidden network")
                        .on_hover_text("For a network that does not announce its name");
                });
                if self.encryption != Encryption::None {
                    let edit = egui::TextEdit::singleline(&mut self.password);
                    field(ui, "Password", edit.password(!self.show_password));
                    ui.checkbox(&mut self.show_password, "Show the password");
                    hint(
                        ui,
                        "Everybody who can scan the code can read the password. It is not \
                         written to the activity log.",
                    );
                }
            }
            QrContent::Phone => line_field(ui, "Phone number", &mut self.phone),
            QrContent::Email => {
                line_field(ui, "E-mail address", &mut self.address);
                line_field(ui, "Subject", &mut self.subject);
                let edit = egui::TextEdit::multiline(&mut self.mail).desired_rows(2);
                field(ui, "Message", edit);
            }
            QrContent::Sms => {
                line_field(ui, "Phone number", &mut self.sms_number);
                let edit = egui::TextEdit::multiline(&mut self.message).desired_rows(2);
                field(ui, "Message", edit);
            }
            QrContent::Contact => {
                let c = &mut self.contact;
                for (name, text) in [
                    ("First name", &mut c.given_name),
                    ("Last name", &mut c.family_name),
                    ("Company", &mut c.organization),
                    ("Phone number", &mut c.phone),
                    ("E-mail address", &mut c.email),
                    ("Web address", &mut c.url),
                ] {
                    line_field(ui, name, text);
                }
                hint(ui, "Empty fields are left out.");
            }
        }
    }

    /// Wi-Fi codes hold a password, also when somebody writes one by hand.
    fn is_private(&self) -> bool {
        self.content == QrContent::Wifi
            || self.content == QrContent::Text && holds_wifi_password(self.text.as_bytes())
    }

    /// The text in the code.
    fn data(&self) -> Result<String, String> {
        match self.content {
            QrContent::Web => qr_content::url(&self.web),
            QrContent::Text => {
                if self.text.trim().is_empty() {
                    return Err("Type the text for the code.".into());
                }
                Ok(self.text.clone())
            }
            QrContent::Wifi => {
                let security = match self.encryption {
                    Encryption::Wpa => WifiSecurity::Wpa(&self.password),
                    Encryption::Wep => WifiSecurity::Wep(&self.password),
                    Encryption::None => WifiSecurity::Open,
                };
                qr_content::wifi(&self.network, security, self.hidden)
            }
            QrContent::Phone => qr_content::phone(&self.phone),
            QrContent::Email => qr_content::email(&self.address, &self.subject, &self.mail),
            QrContent::Sms => qr_content::sms(&self.sms_number, &self.message),
            QrContent::Contact => qr_content::contact(&Contact {
                given_name: &self.contact.given_name,
                family_name: &self.contact.family_name,
                organization: &self.contact.organization,
                phone: &self.contact.phone,
                email: &self.contact.email,
                url: &self.contact.url,
            }),
        }
        .map_err(|ContentError { field, reason }| sentence(&format!("{field}: {reason}")))
    }

    fn append(&self, esc: &mut EscPos, paper: u16) -> Result<(), String> {
        let data = self.data()?;
        let data = data.as_bytes();
        let width = qr_width(data, self.module, self.level).map_err(|e| match e {
            EscPosError::TooLong { len, max, .. } => format!(
                "This is too much for one QR code: {len} bytes, at most {max} fit with this \
                 damage protection. Letters with accents count more than once."
            ),
            e => explain(&e),
        })?;
        check_fit("QR code", width, paper, "Use a smaller size.")?;
        esc.qr(data, self.module, self.level)
            .map_err(|e| explain(&e))?;
        Ok(())
    }
}

/// True for data that contains the text of a Wi-Fi code.
pub(super) fn holds_wifi_password(data: &[u8]) -> bool {
    const START: &[u8] = b"WIFI:";
    data.windows(START.len())
        .any(|w| w.eq_ignore_ascii_case(START))
}

// -- PDF417 -----------------------------------------------------------------

struct Pdf417Form {
    data: String,
    layout: Pdf417,
}

impl Default for Pdf417Form {
    fn default() -> Self {
        Pdf417Form {
            data: "Ticket 000123".into(),
            layout: Pdf417::default(),
        }
    }
}

impl Pdf417Form {
    const MODULE_WIDTHS: std::ops::RangeInclusive<u8> = 2..=8;

    /// Width of the code, or of the narrowest one while the printer chooses
    /// the columns.
    fn width(&self, module_width: u8) -> Option<SymbolWidth> {
        let columns = self.layout.columns.max(1);
        Pdf417 {
            columns,
            module_width,
            ..self.layout
        }
        .width()
    }

    fn ui(&mut self, ui: &mut egui::Ui, paper: u16) {
        let name = ui.label("Data").id;
        ui.add(
            egui::TextEdit::multiline(&mut self.data)
                .desired_rows(2)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(name);
        ui.label(RichText::new("Letters, digits and signs without accents scan best.").weak());
        ui.horizontal_wrapped(|ui| {
            labelled(ui, "Columns", |ui| {
                ui.add(
                    egui::DragValue::new(&mut self.layout.columns)
                        .range(0..=30)
                        .custom_formatter(|n, _| match n {
                            0.0 => "automatic".into(),
                            n => format!("{n}"),
                        }),
                )
                .on_hover_text("More columns make the code wider and lower. 0 is automatic.")
            });
            labelled(ui, "Size", |ui| {
                ui.add(egui::Slider::new(
                    &mut self.layout.module_width,
                    Self::MODULE_WIDTHS,
                ))
            });
            labelled(ui, "Row height", |ui| {
                ui.add(egui::Slider::new(&mut self.layout.row_height, 2..=8))
                    .on_hover_text("As a multiple of the size. 3 to 5 scans best.")
            });
            labelled(ui, "Damage protection", |ui| {
                ui.add(egui::Slider::new(&mut self.layout.ec_level, 0..=8))
                    .on_hover_text("0 is the least. Each step makes the code larger.")
            });
            ui.checkbox(&mut self.layout.truncated, "Leave out the right side")
                .on_hover_text("Makes the code narrower, but damage spoils it sooner.");
        });
        if self.layout.columns != 0 {
            if let Some(width) = self.width(self.layout.module_width) {
                let fits = |n: &u8| self.width(*n).is_some_and(|w| w.fits(paper.into()));
                let largest = Self::MODULE_WIDTHS.rev().find(fits);
                size_ui(ui, width, paper, &mut self.layout.module_width, largest);
            }
        }
    }

    fn append(&self, esc: &mut EscPos, paper: u16) -> Result<(), String> {
        if self.data.trim().is_empty() {
            return Err("Type the data of the code.".into());
        }
        if let Some(width) = self.width(self.layout.module_width) {
            check_fit(
                "PDF417 code",
                width,
                paper,
                "Use a smaller size or fewer columns.",
            )?;
        }
        esc.pdf417(self.data.as_bytes(), &self.layout)
            .map_err(|e| match e {
                EscPosError::TooLong { .. } | EscPosError::OutOfRange { .. } => {
                    "This is too much for one PDF417 code. Use less data, more columns or less \
                     damage protection."
                        .to_string()
                }
                e => explain(&e),
            })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{assert_nothing_is_cut_off, sent, Fixture, User};
    use rongta_escpos::decode::decode;
    use rongta_escpos::guard::{inspect, Policy};

    /// The commands in the notation of the manuals, for `contains`.
    fn commands(data: &[u8]) -> Vec<String> {
        decode(data).map(|c| c.to_string()).collect()
    }

    fn barcode(kind: BarcodeKind, data: &str) -> CodesPage {
        CodesPage {
            barcode: BarcodeForm {
                kind,
                data: data.into(),
                ..BarcodeForm::default()
            },
            ..CodesPage::default()
        }
    }

    fn qr(form: QrForm) -> CodesPage {
        CodesPage {
            symbol: Symbol::Qr,
            qr: form,
            ..CodesPage::default()
        }
    }

    fn contains(data: &[u8], part: &[u8]) -> bool {
        data.windows(part.len()).any(|w| w == part)
    }

    #[test]
    fn every_kind_has_a_valid_example() {
        for info in &BARCODES {
            let page = barcode(info.kind, info.example);
            let data = page.bytes(576).unwrap();
            assert_eq!(inspect(&data).policy(), Policy::Send, "{}", info.name);
            let number = rongta_escpos::symbols::symbology(info.kind) + 65;
            assert!(contains(&data, &[0x1D, b'k', number]), "{}", info.name);
            // Readable text below in font A, the height and the bar width.
            for command in [&b"\x1DH\x02"[..], b"\x1Df\x00", b"\x1Dh\x50", b"\x1Dw\x03"] {
                assert!(contains(&data, command), "{} {command:?}", info.name);
            }
            assert!(data.starts_with(b"\x1B@\x1Ba\x01"));
            assert!(data.ends_with(b"\n\n\n\x1DVB\x00\x1B@"));
        }
    }

    #[test]
    fn choosing_a_kind_brings_its_example_but_keeps_own_data() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1200.0);
        let mut page = CodesPage::default();
        for info in BARCODES.iter().rev() {
            user.choose("Kind", info.name, &mut |ui| page.show(ui, &fixture.env()));
            assert_eq!(page.barcode.data, info.example);
        }
        user.fill("Data", "4006381333931", &mut |ui| {
            page.show(ui, &fixture.env())
        });
        user.choose("Kind", "EAN-13", &mut |ui| page.show(ui, &fixture.env()));
        assert_eq!(page.barcode.data, "4006381333931");
    }

    #[test]
    fn the_check_digit_is_added_or_explained() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1200.0);
        let mut page = barcode(BarcodeKind::Ean13, "4 006381 33393");
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        assert!(user
            .find("With its check digit: 4006381333931", &mut draw)
            .is_some());
        let actions = user.click("Print barcode", &mut draw);
        assert!(contains(sent(&actions).1, b"\x1Dk\x43\x0D4006381333931"));

        user.fill("Data", "4006381333939", &mut draw);
        assert!(!user.find("Print barcode", &mut draw).unwrap().enabled);
        let shown = user.look(&mut draw);
        assert!(
            shown.iter().any(|w| w.name.contains("must be 1, not 9")),
            "{shown:?}"
        );
        user.click("Change the last digit to 1", &mut draw);
        let actions = user.click("Print barcode", &mut draw);
        assert!(contains(sent(&actions).1, b"4006381333931"));

        user.fill("Data", "12", &mut draw);
        assert!(user
            .find("EAN-13 needs 12 or 13 digits.", &mut draw)
            .is_some());
        user.click("Use the example 400638133393", &mut draw);
        assert!(user.find("Print barcode", &mut draw).unwrap().enabled);
    }

    /// 16 characters of CODE39 fit 80 mm paper only with narrow bars.
    #[test]
    fn a_barcode_that_is_too_wide_gets_the_largest_size_that_fits() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1200.0);
        let mut page = barcode(BarcodeKind::Code39, "ABCDEFGHIJKLMNOP");
        page.barcode.width = 6;
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        assert!(!user.find("Print barcode", &mut draw).unwrap().enabled);
        user.click("Use the largest size that fits", &mut draw);
        let actions = user.click("Print barcode", &mut draw);
        assert!(contains(sent(&actions).1, b"\x1Dw\x02"));
        assert!(user
            .find("Use the largest size that fits", &mut draw)
            .is_none());

        let long = "ABCDEFGHIJKLMNOP".repeat(3);
        let e = barcode(BarcodeKind::Code39, &long).bytes(576).unwrap_err();
        assert!(e.contains("Even the smallest size does not fit"), "{e}");
        // What fits 80 mm paper may not fit 58 mm paper.
        let page = barcode(BarcodeKind::Code39, "ABC-1234");
        assert!(page.bytes(576).is_ok());
        assert!(page.bytes(384).unwrap_err().contains("room for 48 mm"));
    }

    #[test]
    fn code128_packs_numbers_and_takes_code_sets_only_when_told() {
        let mut page = barcode(BarcodeKind::Code128, "No.123456");
        let packed = b"\x1Dk\x49\x0A{BNo.{C\x0C\x22\x38";
        assert!(contains(&page.bytes(576).unwrap(), packed));
        page.barcode.data = "{BNo.{C123456".into();
        assert!(!contains(&page.bytes(576).unwrap(), packed));
        page.barcode.code_sets = true;
        assert!(contains(&page.bytes(576).unwrap(), packed));
        page.barcode = BarcodeForm {
            data: "Caf\u{e9}".into(),
            ..BarcodeForm::default()
        };
        let e = page.bytes(576).unwrap_err();
        assert!(e.contains("letters with accents"), "{e}");
    }

    #[test]
    fn a_wifi_code_is_private_and_hides_its_password() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1200.0);
        let mut page = CodesPage::default();
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.click("QR code", &mut draw);
        user.choose("What the code does", "Join a Wi-Fi network", &mut draw);
        user.fill("Network name", "Rosie;Guest", &mut draw);
        assert!(!user.find("Print QR code", &mut draw).unwrap().enabled);
        user.fill("Password", "espresso1", &mut draw);
        let shown = user.look(&mut draw);
        assert!(
            !shown
                .iter()
                .any(|w| w.name.contains("espresso1") || w.value.contains("espresso1")),
            "{shown:?}"
        );
        let actions = user.click("Print QR code", &mut draw);
        let (label, data, private) = sent(&actions);
        assert_eq!((label, private), ("Print QR code", true));
        assert!(contains(data, b"WIFI:T:WPA;S:Rosie\\;Guest;P:espresso1;"));
        user.click("Show the password", &mut draw);
        assert_eq!(user.find("Password", &mut draw).unwrap().value, "espresso1");

        // An open network has no password, but nobody needs its name either.
        user.choose("Encryption", "None", &mut draw);
        let actions = user.click("Print QR code", &mut draw);
        assert!(!contains(sent(&actions).1, b"espresso1"));

        // A code written by hand is as private.
        for (text, private) in [("wifi:S:x;P:secret;;", true), ("Hello", false)] {
            let page = qr(QrForm {
                content: QrContent::Text,
                text: text.into(),
                ..QrForm::default()
            });
            assert_eq!(page.is_private(), private, "{text}");
        }
    }

    #[test]
    fn a_web_address_gets_its_scheme() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1200.0);
        let mut page = qr(QrForm::default());
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.fill("Web address", "example.com/caf\u{e9}", &mut draw);
        assert!(!user.find("Print QR code", &mut draw).unwrap().enabled);
        user.click("Add https:// in front", &mut draw);
        assert!(user
            .find("Written as https://example.com/caf%C3%A9", &mut draw)
            .is_some());
        let actions = user.click("Print QR code", &mut draw);
        let (_, data, private) = sent(&actions);
        assert!(contains(data, b"https://example.com/caf%C3%A9"));
        assert!(!private);
    }

    #[test]
    fn the_other_contents_reach_the_code() {
        let form = |content| QrForm {
            content,
            phone: "+1 555 0100".into(),
            address: "shop@example.com".into(),
            subject: "Order".into(),
            sms_number: "5550100".into(),
            message: "Hello".into(),
            contact: ContactForm {
                family_name: "Smith".into(),
                email: "smith@example.com".into(),
                ..ContactForm::default()
            },
            text: "Table 4".into(),
            ..QrForm::default()
        };
        for (content, expected) in [
            (QrContent::Phone, "tel:+15550100"),
            (QrContent::Email, "mailto:shop@example.com?subject=Order"),
            (QrContent::Contact, "smith@example.com"),
            (QrContent::Text, "Table 4"),
        ] {
            let data = qr(form(content)).bytes(576).unwrap();
            assert!(
                contains(&data, expected.as_bytes()),
                "{content:?} {:?}",
                commands(&data)
            );
        }
        let sms = form(QrContent::Sms).data().unwrap();
        assert!(sms.contains("5550100") && sms.contains("Hello"), "{sms}");
        for content in [
            QrContent::Phone,
            QrContent::Email,
            QrContent::Sms,
            QrContent::Contact,
            QrContent::Text,
            QrContent::Wifi,
        ] {
            let empty = qr(QrForm {
                content,
                ..QrForm::default()
            });
            let e = empty.bytes(576).unwrap_err();
            assert!(
                e.ends_with('.') && !e.starts_with(char::is_lowercase),
                "{e}"
            );
        }
    }

    #[test]
    fn a_qr_code_that_is_too_large_says_what_to_do() {
        let fixture = Fixture {
            width_dots: 384,
            ..Fixture::default()
        };
        let user = User::new(1000.0, 1200.0);
        let mut page = qr(QrForm {
            module: 16,
            ..QrForm::default()
        });
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        assert!(!user.find("Print QR code", &mut draw).unwrap().enabled);
        user.click("Use the largest size that fits", &mut draw);
        assert!(user.find("Print QR code", &mut draw).unwrap().enabled);
        let largest = page.qr.module;
        assert!(page.bytes(384).is_ok());
        page.qr.module = largest + 1;
        assert!(page.bytes(384).unwrap_err().contains("smaller size"));

        let page = qr(QrForm {
            content: QrContent::Text,
            text: "x".repeat(4000),
            ..QrForm::default()
        });
        let e = page.bytes(576).unwrap_err();
        assert!(e.contains("too much for one QR code: 4000 bytes"), "{e}");
    }

    #[test]
    fn pdf417_is_checked_against_the_paper() {
        let mut page = CodesPage {
            symbol: Symbol::Pdf417,
            ..CodesPage::default()
        };
        let data = page.bytes(576).unwrap();
        assert!(contains(&data, b"\x1D(k"));
        assert!(contains(&data, b"Ticket 000123"));
        assert_eq!(inspect(&data).policy(), Policy::Send);
        page.pdf417.layout.columns = 30;
        page.pdf417.layout.module_width = 8;
        assert!(page.bytes(576).unwrap_err().contains("fewer columns"));
        page.pdf417.layout.columns = 0;
        page.pdf417.layout.module_width = 2;
        page.pdf417.data = "x".repeat(5000);
        assert!(page.bytes(576).unwrap_err().contains("too much"));
    }

    #[test]
    fn text_stands_around_the_code() {
        let page = CodesPage {
            above: "Caf\u{e9}".into(),
            below: "Thank you".into(),
            ..qr(QrForm::default())
        };
        let data = page.bytes(576).unwrap();
        let at = |part: &[u8]| data.windows(part.len()).position(|w| w == part).unwrap();
        let (large, code) = (at(b"\x1D!\x11"), at(b"https://"));
        let (normal, below) = (at(b"\x1D!\x00"), at(b"Thank you\n"));
        assert!(large < normal && normal < code && code < below);
        let page = CodesPage {
            above: "\u{8336}".into(),
            ..CodesPage::default()
        };
        let e = page.bytes(576).unwrap_err();
        assert!(e.starts_with("Text above the code:"), "{e}");
    }

    #[test]
    fn everything_fits_a_narrow_area() {
        let fixture = Fixture::default();
        for symbol in [Symbol::Barcode, Symbol::Qr, Symbol::Pdf417] {
            let mut page = CodesPage {
                symbol,
                ..CodesPage::default()
            };
            // The wrong check digit adds an explanation and a button.
            page.barcode.kind = BarcodeKind::Ean13;
            page.barcode.data = "4006381333939".into();
            page.pdf417.layout.columns = 4;
            for content in [
                QrContent::Web,
                QrContent::Text,
                QrContent::Wifi,
                QrContent::Phone,
                QrContent::Email,
                QrContent::Sms,
                QrContent::Contact,
            ] {
                page.qr.content = content;
                assert_nothing_is_cut_off(&mut |ui| page.show(ui, &fixture.env()));
                if symbol != Symbol::Qr {
                    break;
                }
            }
        }
    }
}
