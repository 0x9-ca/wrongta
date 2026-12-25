//! ESC/POS command construction.

use std::fmt;

use crate::{codepage, ESC, FS, GS};


/// Horizontal alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Paper cut style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutMode {
    /// Partial cut leaving a small tab.
    Partial,
    /// Full cut.
    Full,
}

/// Barcode symbologies supported by `GS k` (function B, length-prefixed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarcodeKind {
    UpcA,
    UpcE,
    Ean13,
    Ean8,
    Code39,
    Itf,
    Codabar,
    Code93,
    /// CODE128. Data without a selector prints as it is in code set B.
    ///
    /// Data that starts with `{A`, `{B` or `{C` uses the selector syntax of
    /// `GS k`: `{A`, `{B` and `{C` change the code set, `{S` takes one
    /// character from the other of sets A and B, `{1` to `{4` are FNC1 to
    /// FNC4 and `{{` is a literal `{`. In code set C the data is written as
    /// ordinary digits, two per symbol character: `{C123456` prints 123456.
    /// [`code128_auto`] writes this syntax for a plain text.
    Code128,
}

impl BarcodeKind {
    /// `m` of `GS k m n d1..dn` (function B).
    fn function_b_id(self) -> u8 {
        match self {
            BarcodeKind::UpcA => 65,
            BarcodeKind::UpcE => 66,
            BarcodeKind::Ean13 => 67,
            BarcodeKind::Ean8 => 68,
            BarcodeKind::Code39 => 69,
            BarcodeKind::Itf => 70,
            BarcodeKind::Codabar => 71,
            BarcodeKind::Code93 => 72,
            BarcodeKind::Code128 => 73,
        }
    }

    /// The complete number of an EAN or UPC barcode: a missing check digit is
    /// appended, a wrong one is refused with
    /// [`EscPosError::WrongCheckDigit`], which names the right one.
    ///
    /// The six, seven or eight digit forms of UPC-E give all eight digits
    /// (number system 0, the six printed digits, check digit); the 11 and 12
    /// digit forms give the 12 digits of the UPC-A number. The other
    /// symbologies have no check digit in their data and return it unchanged.
    /// In every case the data is validated as [`EscPos::barcode`] does, which
    /// also accepts the result.
    pub fn with_check_digit(self, data: &str) -> Result<String, EscPosError> {
        let encoded = self.encode_data(data.as_bytes())?;
        let full_length = match self {
            BarcodeKind::UpcA => 12,
            BarcodeKind::Ean13 => 13,
            BarcodeKind::Ean8 => 8,
            BarcodeKind::UpcE => {
                // The check digit of UPC-E is that of the expanded number.
                let check = char::from(gs1_check_digit(&encoded[..11]));
                return Ok(match data.len() {
                    6 => format!("0{data}{check}"),
                    7 | 11 => format!("{data}{check}"),
                    _ => data.to_string(),
                });
            }
            _ => return Ok(data.to_string()),
        };
        let mut number = data.to_string();
        if number.len() < full_length {
            number.push(char::from(gs1_check_digit(&encoded)));
        }
        Ok(number)
    }

    /// Refuse a number whose last digit is not its check digit.
    fn verify_check_digit(self, number: &[u8]) -> Result<(), EscPosError> {
        if let Some((&found, digits)) = number.split_last() {
            let expected = gs1_check_digit(digits);
            if found != expected {
                return Err(EscPosError::WrongCheckDigit {
                    kind: self,
                    expected: char::from(expected),
                    found: char::from(found),
                });
            }
        }
        Ok(())
    }

    /// Normalise and validate barcode data for this symbology.
    fn encode_data(self, data: &[u8]) -> Result<Vec<u8>, EscPosError> {
        let invalid = |reason: &'static str| EscPosError::InvalidBarcode { kind: self, reason };
        let all_digits = data.iter().all(u8::is_ascii_digit);
        let encoded = match self {
            BarcodeKind::UpcA => {
                if !(all_digits && matches!(data.len(), 11 | 12)) {
                    return Err(invalid("UPC-A needs 11 or 12 digits"));
                }
                if data.len() == 12 {
                    self.verify_check_digit(data)?;
                }
                data.to_vec()
            }
            BarcodeKind::UpcE => {
                let ok_len = matches!(data.len(), 6 | 7 | 8 | 11 | 12);
                let ok_prefix = data.len() == 6 || data.first() == Some(&b'0');
                if !(all_digits && ok_len && ok_prefix) {
                    return Err(invalid(
                        "UPC-E needs 6 digits, or 7, 8, 11 or 12 digits starting with 0",
                    ));
                }
                // Rongta's RP80 command set takes only the 11 or 12 digits of
                // the UPC-A number, so the short forms are written out.
                match data {
                    [_, _, _, _, _, _] => expand_upc_e(data).to_vec(),
                    [_, six @ .., check] if six.len() == 6 => {
                        let mut number = expand_upc_e(six).to_vec();
                        number.push(*check);
                        self.verify_check_digit(&number)?;
                        number.truncate(11);
                        number
                    }
                    [_, six @ ..] if six.len() == 6 => expand_upc_e(six).to_vec(),
                    _ => {
                        if !has_upc_e_form(&data[..11]) {
                            return Err(invalid(
                                "this UPC-A number has too few zeros for the short UPC-E form; \
                                 print it as UPC-A",
                            ));
                        }
                        if data.len() == 12 {
                            self.verify_check_digit(data)?;
                        }
                        data.to_vec()
                    }
                }
            }
            BarcodeKind::Ean13 => {
                if !(all_digits && matches!(data.len(), 12 | 13)) {
                    return Err(invalid("EAN-13 needs 12 or 13 digits"));
                }
                if data.len() == 13 {
                    self.verify_check_digit(data)?;
                }
                data.to_vec()
            }
            BarcodeKind::Ean8 => {
                if !(all_digits && matches!(data.len(), 7 | 8)) {
                    return Err(invalid("EAN-8 needs 7 or 8 digits"));
                }
                if data.len() == 8 {
                    self.verify_check_digit(data)?;
                }
                data.to_vec()
            }
            BarcodeKind::Code39 => {
                // `*` is the start and stop character, which the printer adds.
                let data = match data {
                    [b'*', inner @ .., b'*'] => inner,
                    _ => data,
                };
                if data.is_empty() || !data.iter().all(|b| is_code39(*b)) {
                    return Err(invalid("CODE39 accepts 0-9, A-Z, space and $%+-./"));
                }
                data.to_vec()
            }
            BarcodeKind::Itf => {
                if !(all_digits && !data.is_empty() && data.len().is_multiple_of(2)) {
                    return Err(invalid("ITF needs an even number of digits"));
                }
                data.to_vec()
            }
            BarcodeKind::Codabar => {
                let data = data.to_ascii_uppercase();
                let ok = match data.as_slice() {
                    [b'A'..=b'D', inner @ .., b'A'..=b'D'] => {
                        !inner.is_empty()
                            && inner
                                .iter()
                                .all(|b| b.is_ascii_digit() || b"$+-./:".contains(b))
                    }
                    _ => false,
                };
                if !ok {
                    return Err(invalid(
                        "CODABAR needs a start and a stop character from A to D around \
                         0-9 and $+-./:, for example A123456A",
                    ));
                }
                data
            }
            BarcodeKind::Code93 => {
                if data.is_empty() || !data.is_ascii() {
                    return Err(invalid("CODE93 accepts ASCII 0x00-0x7F"));
                }
                data.to_vec()
            }
            BarcodeKind::Code128 => {
                if data.is_empty() {
                    return Err(invalid("CODE128 data is empty"));
                }
                if !data.is_ascii() {
                    return Err(invalid("CODE128 accepts ASCII 0x00-0x7F"));
                }
                if let [b'{', b'A' | b'B' | b'C', ..] = data {
                    encode_code128(data)?
                } else {
                    if data.iter().any(|b| *b < 0x20) {
                        return Err(invalid(
                            "CODE128 code set B accepts printable ASCII; \
                             prefix the data with {A for control characters",
                        ));
                    }
                    // Counted in the caller's characters: `{B` and the second
                    // `{` of each pair are added here.
                    let braces = data.iter().filter(|b| **b == b'{').count();
                    let max = (usize::from(u8::MAX) - 2).saturating_sub(braces);
                    if data.len() > max {
                        return Err(EscPosError::TooLong {
                            what: "barcode data",
                            len: data.len(),
                            max,
                        });
                    }
                    let mut out = Vec::with_capacity(data.len() + 2);
                    out.extend_from_slice(b"{B");
                    push_code128_text(&mut out, data);
                    out
                }
            }
        };
        if encoded.len() > usize::from(u8::MAX) {
            return Err(EscPosError::TooLong {
                what: "barcode data",
                len: encoded.len(),
                max: usize::from(u8::MAX),
            });
        }
        Ok(encoded)
    }
}

/// The GS1 check digit (as an ASCII digit) of `digits`, which must be ASCII
/// digits without the check digit. The digits count 3 and 1 in turn, starting
/// with 3 at the right end.
fn gs1_check_digit(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .rev()
        .zip([3, 1].into_iter().cycle())
        .map(|(digit, weight)| u32::from(digit - b'0') * weight)
        .sum();
    // At most 9, so the cast keeps the value.
    b'0' + ((10 - sum % 10) % 10) as u8
}

/// The 11 digit UPC-A number (without check digit) that the six printed
/// digits of a UPC-E barcode stand for. `six` must hold six ASCII digits.
fn expand_upc_e(six: &[u8]) -> [u8; 11] {
    let mut out = [b'0'; 11];
    // How many of the six digits belong to the manufacturer part, and where
    // the others go. The last digit selects the rule.
    match six[5] {
        b'0'..=b'2' => {
            out[1..3].copy_from_slice(&six[..2]);
            out[3] = six[5];
            out[8..].copy_from_slice(&six[2..5]);
        }
        b'3' => {
            out[1..4].copy_from_slice(&six[..3]);
            out[9..].copy_from_slice(&six[3..5]);
        }
        b'4' => {
            out[1..5].copy_from_slice(&six[..4]);
            out[10] = six[4];
        }
        _ => {
            out[1..6].copy_from_slice(&six[..5]);
            out[10] = six[5];
        }
    }
    out
}

/// True when the 11 digit UPC-A number `u` can be written as UPC-E.
fn has_upc_e_form(u: &[u8]) -> bool {
    [
        [u[1], u[2], u[8], u[9], u[10], u[3]],
        [u[1], u[2], u[3], u[9], u[10], b'3'],
        [u[1], u[2], u[3], u[4], u[10], b'4'],
        [u[1], u[2], u[3], u[4], u[5], u[10]],
    ]
    .iter()
    .any(|six| expand_upc_e(six) == u)
}

fn is_code39(b: u8) -> bool {
    b.is_ascii_digit() || b.is_ascii_uppercase() || b" $%+-./".contains(&b)
}

/// Append `text` with every `{` doubled, as code set B data.
fn push_code128_text(out: &mut Vec<u8>, text: &[u8]) {
    for &b in text {
        out.push(b);
        if b == b'{' {
            out.push(b'{');
        }
    }
}

/// Encode CODE128 data in the selector syntax (see [`BarcodeKind::Code128`]).
///
/// Everything the symbology cannot hold is refused here, because the printer
/// stops the command at the first bad byte and prints the rest as text.
fn encode_code128(data: &[u8]) -> Result<Vec<u8>, EscPosError> {
    let invalid = |reason| EscPosError::InvalidBarcode {
        kind: BarcodeKind::Code128,
        reason,
    };
    let in_set = |set: u8, b: u8| match set {
        b'A' => b < 0x60,
        _ => b >= 0x20 && b != b'{',
    };
    let wrong_character = |set: u8| {
        invalid(match set {
            b'A' => {
                "CODE128 code set A has no lower case and no {|}~; \
                 use {B, and {B{{ for data that starts with {"
            }
            _ => "CODE128 code set B has no control characters; use {A for them",
        })
    };
    let mut out = Vec::with_capacity(data.len());
    let mut set = 0u8;
    let mut has_data = false;
    let mut rest = data;
    while let Some((&b, tail)) = rest.split_first() {
        rest = tail;
        if b == b'{' {
            let selector = rest.first().copied();
            rest = rest.get(1..).unwrap_or_default();
            match selector {
                Some(new @ (b'A' | b'B' | b'C')) => {
                    // Selecting the active set again would add a symbol
                    // character with another meaning (FNC4).
                    if new != set {
                        out.extend_from_slice(&[b'{', new]);
                        set = new;
                    }
                }
                Some(b'1') => out.extend_from_slice(b"{1"),
                Some(fnc @ b'2'..=b'4') if set != b'C' => out.extend_from_slice(&[b'{', fnc]),
                Some(b'{') if set == b'B' => {
                    out.extend_from_slice(b"{{");
                    has_data = true;
                }
                Some(b'{') if set == b'A' => return Err(wrong_character(set)),
                Some(b'S') if set != b'C' => {
                    out.extend_from_slice(b"{S");
                    let other = if set == b'A' { b'B' } else { b'A' };
                    match rest {
                        [b'{', b'{', tail @ ..] if other == b'B' => {
                            out.extend_from_slice(b"{{");
                            rest = tail;
                        }
                        [c, tail @ ..] if in_set(other, *c) => {
                            out.push(*c);
                            rest = tail;
                        }
                        [] => return Err(invalid("CODE128 {S needs a character after it")),
                        _ => return Err(wrong_character(other)),
                    }
                    has_data = true;
                }
                _ => {
                    return Err(invalid(
                        "CODE128 allows after { only A, B, C, 1 to 4, S or a second {, \
                         and in code set C only A, B or 1",
                    ))
                }
            }
        } else if set == b'C' {
            match (b, rest) {
                (b'0'..=b'9', [low @ b'0'..=b'9', tail @ ..]) => {
                    out.push((b - b'0') * 10 + (low - b'0'));
                    rest = tail;
                }
                _ => {
                    return Err(invalid(
                        "CODE128 code set C takes pairs of digits; \
                         use {B for a single digit or other characters",
                    ))
                }
            }
            has_data = true;
        } else {
            if !in_set(set, b) {
                return Err(wrong_character(set));
            }
            out.push(b);
            has_data = true;
        }
    }
    if has_data {
        Ok(out)
    } else {
        Err(invalid("CODE128 data is empty"))
    }
}

/// Write plain `text` in the CODE128 selector syntax with the shortest mix of
/// code sets B and C, for [`EscPos::barcode`] and [`barcode_width`].
///
/// Code set C packs two digits into one symbol character, so a long number
/// prints in about half the width: `No.123456` becomes `{BNo.{C123456`. Every
/// character of `text` is data, `{` included. Printable ASCII only; control
/// characters need code set A, which the caller has to select.
///
/// The bytes follow the example in Rongta's RP80 command set. Code set C has
/// not been tested on the RP332.
pub fn code128_auto(text: &str) -> Result<String, EscPosError> {
    let invalid = |reason| EscPosError::InvalidBarcode {
        kind: BarcodeKind::Code128,
        reason,
    };
    if text.is_empty() {
        return Err(invalid("CODE128 data is empty"));
    }
    if !text.bytes().all(|b| (0x20..0x80).contains(&b)) {
        return Err(invalid("CODE128 code set B accepts printable ASCII"));
    }
    let mut out = String::with_capacity(text.len() + 4);
    let mut set = ' ';
    let mut push = |new: char, part: &str| {
        if part.is_empty() {
            return;
        }
        if new != set {
            out.push('{');
            out.push(new);
            set = new;
        }
        out.push_str(&if new == 'B' {
            part.replace('{', "{{")
        } else {
            part.to_string()
        });
    };
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let at_start = rest.len() == text.len();
        let at_end = digits == rest.len();
        // A change of set costs one symbol character, and code set C at the
        // start none, so shorter runs would not get narrower.
        let shortest = match (at_start, at_end) {
            (true, true) if digits == 2 => 2,
            (true, _) | (_, true) => 4,
            _ => 6,
        };
        if digits >= shortest {
            // The odd digit of a run goes to the side that is in set B anyway.
            let odd = digits % 2;
            let pairs_start = if at_start { 0 } else { odd };
            let pairs_end = pairs_start + digits - odd;
            push('B', &rest[..pairs_start]);
            push('C', &rest[pairs_start..pairs_end]);
            push('B', &rest[pairs_end..digits]);
            rest = &rest[digits..];
        } else {
            let text_len = rest[digits..]
                .bytes()
                .take_while(|b| !b.is_ascii_digit())
                .count();
            push('B', &rest[..digits + text_len]);
            rest = &rest[digits + text_len..];
        }
    }
    Ok(out)
}

/// Error returned by command builders whose arguments are out of range.
///
/// A builder that returns this error has not appended anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EscPosError {
    /// Payload longer than the command's length field (or the spec) allows.
    TooLong {
        what: &'static str,
        len: usize,
        max: usize,
    },
    /// Empty payload where the command needs data.
    Empty { what: &'static str },
    /// Data does not match the selected barcode symbology.
    InvalidBarcode {
        kind: BarcodeKind,
        reason: &'static str,
    },
    /// The last digit of an EAN or UPC number is not its check digit.
    WrongCheckDigit {
        kind: BarcodeKind,
        expected: char,
        found: char,
    },
    /// The text has characters that none of the printer's code pages contains
    /// (see [`EscPos::text_encoded`]).
    Unprintable(codepage::Unprintable),
    /// A numeric parameter is outside the range allowed by the command.
    OutOfRange {
        what: &'static str,
        value: usize,
        min: usize,
        max: usize,
    },
    /// The bitmap data length does not match the header.
    LengthMismatch {
        what: &'static str,
        expected: usize,
        actual: usize,
    },
    /// A signed parameter is outside the range allowed by the command.
    OutOfRangeSigned {
        what: &'static str,
        value: i64,
        min: i64,
        max: i64,
    },
    /// A value or command that must never be sent.
    Forbidden { what: &'static str },
}

impl fmt::Display for EscPosError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EscPosError::TooLong { what, len, max } => {
                write!(f, "{what} is {len} bytes, the maximum is {max}")
            }
            EscPosError::Empty { what } => write!(f, "{what} is empty"),
            EscPosError::InvalidBarcode { kind, reason } => {
                write!(f, "invalid {kind:?} barcode data: {reason}")
            }
            EscPosError::WrongCheckDigit {
                kind,
                expected,
                found,
            } => write!(
                f,
                "invalid {kind:?} barcode data: the last digit is the check digit and must be \
                 {expected}, not {found}"
            ),
            EscPosError::Unprintable(unprintable) => unprintable.fmt(f),
            EscPosError::OutOfRange {
                what,
                value,
                min,
                max,
            } => write!(f, "{what} {value} is outside {min}..={max}"),
            EscPosError::LengthMismatch {
                what,
                expected,
                actual,
            } => write!(f, "{what}: expected {expected} bytes, got {actual}"),
            EscPosError::OutOfRangeSigned {
                what,
                value,
                min,
                max,
            } => write!(f, "{what} {value} is outside {min}..={max}"),
            EscPosError::Forbidden { what } => write!(f, "refused: {what}"),
        }
    }
}

impl std::error::Error for EscPosError {}

/// Largest QR payload accepted by `GS ( k` function 180 (`pL pH` <= 7092).
/// Only digits at level L reach it: other text and higher levels hold less,
/// down to 1273 bytes of arbitrary data at level H.
pub const QR_MAX_DATA: usize = 7089;
/// Largest `GS v 0` width in bytes (1024 dots).
pub const RASTER_MAX_WIDTH_BYTES: u16 = 128;
/// Largest `GS v 0` height in rows. Rongta's RP80 command set allows 4095
/// rows but limits `yH` to 8, so 8 x 256 + 255 rows satisfy both.
pub const RASTER_MAX_ROWS: u16 = 2303;
/// Band height used by [`EscPos::raster_image`]; small enough for the
/// receive buffer of every supported model.
pub const RASTER_BAND_ROWS: u16 = 2047;
/// Largest `ESC *` width in dots.
pub const COLUMN_BITMAP_MAX_DOTS: u16 = 1023;

fn check_range(
    what: &'static str,
    value: usize,
    min: usize,
    max: usize,
) -> Result<(), EscPosError> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(EscPosError::OutOfRange {
            what,
            value,
            min,
            max,
        })
    }
}

/// QR error-correction level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrErrorCorrection {
    Low,
    Medium,
    Quartile,
    High,
}

impl QrErrorCorrection {
    /// Column of this level in the capacity tables.
    fn index(self) -> usize {
        match self {
            QrErrorCorrection::Low => 0,
            QrErrorCorrection::Medium => 1,
            QrErrorCorrection::Quartile => 2,
            QrErrorCorrection::High => 3,
        }
    }
}

/// Where the printer writes the data of a barcode as readable text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BarcodeTextPosition {
    /// No text (the printer's default after `ESC @`).
    #[default]
    None,
    Above,
    Below,
    AboveAndBelow,
}

/// Font of the readable text of a barcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BarcodeTextFont {
    /// 12 x 24 dots.
    #[default]
    A,
    /// 9 x 17 dots.
    B,
}

/// The human readable text of a barcode, for [`EscPos::barcode_text`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BarcodeText {
    pub position: BarcodeTextPosition,
    pub font: BarcodeTextFont,
}

/// Connector pin that opens the cash drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawerPin {
    /// The usual first drawer, also used by the Windows queue setting.
    Pin2,
    /// The second drawer.
    Pin5,
}

// ---------------------------------------------------------------------------
// Printed width of barcodes and 2D codes
// ---------------------------------------------------------------------------

/// Smallest module width of a barcode (`GS w`).
pub const BARCODE_MIN_WIDTH: u8 = 2;
/// Largest module width of a barcode (`GS w`).
pub const BARCODE_MAX_WIDTH: u8 = 6;
/// Largest QR module size in dots.
pub const QR_MAX_MODULE: u8 = 16;

/// Printed width of a barcode or 2D code, without the white space a scanner
/// needs on both sides.
///
/// Rongta's command set says a barcode wider than the print area is not
/// printed: the printer only feeds paper. Callers should check
/// [`fits`](Self::fits) and tell the user, since no error comes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolWidth {
    dots: u32,
}

impl SymbolWidth {
    pub fn dots(self) -> u32 {
        self.dots
    }

    /// True when the symbol fits a print area of `paper_dots` dots: 384 for
    /// 58 mm, 512 for 76 mm and 576 for 80 mm paper at 203 dpi.
    pub fn fits(self, paper_dots: u32) -> bool {
        self.dots <= paper_dots
    }
}

/// Width of the barcode that [`EscPos::barcode`] prints for the same
/// arguments. Fails exactly when `barcode` does.
///
/// EAN, UPC, CODE93 and CODE128 have a fixed number of modules. For CODE39,
/// ITF and CODABAR the thick elements follow the `GS w` table of Rongta's
/// RP80 command set.
pub fn barcode_width(
    kind: BarcodeKind,
    data: &[u8],
    width: u8,
) -> Result<SymbolWidth, EscPosError> {
    let encoded = kind.encode_data(data)?;
    let thin = u32::from(barcode_module(width));
    // Thin elements are 2 to 6 dots. The last value is 15 in one POS-80XX
    // manual; the larger one keeps the result on the safe side.
    let thick = [5, 8, 10, 13, 16][usize::from(barcode_module(width) - BARCODE_MIN_WIDTH)];
    // At most 255 bytes.
    let n = encoded.len() as u32;
    let dots = match kind {
        BarcodeKind::UpcA | BarcodeKind::Ean13 => 95 * thin,
        BarcodeKind::Ean8 => 67 * thin,
        BarcodeKind::UpcE => 51 * thin,
        // Nine elements per character, three of them thick, with a thin gap
        // between characters; the printer adds the start and stop character.
        BarcodeKind::Code39 => (n + 2) * (6 * thin + 3 * thick) + (n + 1) * thin,
        // Five elements per digit, two of them thick, plus start and stop.
        BarcodeKind::Itf => n * (3 * thin + 2 * thick) + 6 * thin + thick,
        // Seven elements per character with two or three thick ones.
        BarcodeKind::Codabar => {
            let narrow = encoded
                .iter()
                .filter(|b| b.is_ascii_digit() || matches!(b, b'-' | b'$'))
                .count() as u32;
            narrow * (5 * thin + 2 * thick) + (n - narrow) * (4 * thin + 3 * thick) + (n - 1) * thin
        }
        // Nine modules per character; start, stop and two check characters
        // plus the closing bar. Characters outside the CODE39 set need two.
        BarcodeKind::Code93 => {
            let symbols: u32 = encoded.iter().map(|b| if is_code39(*b) { 1 } else { 2 }).sum();
            (9 * symbols + 37) * thin
        }
        // Eleven modules per character; start, check character and stop
        // take 35. The first selector is the start character.
        BarcodeKind::Code128 => {
            let mut symbols = 0;
            let mut bytes = encoded.iter();
            while let Some(b) = bytes.next() {
                if *b == b'{' {
                    bytes.next();
                }
                symbols += 1;
            }
            (11 * (symbols - 1) + 35) * thin
        }
    };
    Ok(SymbolWidth { dots })
}

/// The largest module width (2 to 6) at which the barcode fits `paper_dots`,
/// `None` when it is too wide even at the smallest.
pub fn largest_barcode_width(
    kind: BarcodeKind,
    data: &[u8],
    paper_dots: u32,
) -> Result<Option<u8>, EscPosError> {
    for width in (BARCODE_MIN_WIDTH..=BARCODE_MAX_WIDTH).rev() {
        if barcode_width(kind, data, width)?.fits(paper_dots) {
            return Ok(Some(width));
        }
    }
    Ok(None)
}

/// The module width sent for a requested `width`. Rongta's command set
/// allows 2 to 6 for `GS w`; after an ignored value the printer would use its
/// default of 3 dots.
fn barcode_module(width: u8) -> u8 {
    width.clamp(BARCODE_MIN_WIDTH, BARCODE_MAX_WIDTH)
}

/// Bytes a QR code of version 1 to 40 holds in byte mode at level L, M, Q
/// and H (ISO/IEC 18004).
const QR_BYTE_CAPACITY: [[u16; 4]; 40] = [
    [17, 14, 11, 7], [32, 26, 20, 14], [53, 42, 32, 24], [78, 62, 46, 34],
    [106, 84, 60, 44], [134, 106, 74, 58], [154, 122, 86, 64], [192, 152, 108, 84],
    [230, 180, 130, 98], [271, 213, 151, 119], [321, 251, 177, 137], [367, 287, 203, 155],
    [425, 331, 241, 177], [458, 362, 258, 194], [520, 412, 292, 220], [586, 450, 322, 250],
    [644, 504, 364, 280], [718, 560, 394, 310], [792, 624, 442, 338], [858, 666, 482, 382],
    [929, 711, 509, 403], [1003, 779, 565, 439], [1091, 857, 611, 461], [1171, 911, 661, 511],
    [1273, 997, 715, 535], [1367, 1059, 751, 593], [1465, 1125, 805, 625], [1528, 1190, 868, 658],
    [1628, 1264, 908, 698], [1732, 1370, 982, 742], [1840, 1452, 1030, 790], [1952, 1538, 1112, 842],
    [2068, 1628, 1168, 898], [2188, 1722, 1228, 958], [2303, 1809, 1283, 983], [2431, 1911, 1351, 1051],
    [2563, 1989, 1423, 1093], [2699, 2099, 1499, 1139], [2809, 2213, 1579, 1219], [2953, 2331, 1663, 1273],
];

/// Data bits of the largest QR code (version 40) at level L, M, Q and H.
const QR_MAX_BITS: [usize; 4] = [23_648, 18_672, 13_328, 10_208];

/// Refuse QR data that no QR code can hold at level `ec`.
///
/// The printer chooses how to pack the data, so this uses the least space any
/// packing needs: 10 bits for three digits, 11 bits for two characters of the
/// alphanumeric set and 8 bits for any other byte.
fn check_qr_data(data: &[u8], ec: QrErrorCorrection) -> Result<(), EscPosError> {
    if data.is_empty() {
        return Err(EscPosError::Empty { what: "QR data" });
    }
    // Sixths of a bit per character, and the header of the segment.
    const DIGIT: (usize, usize) = (20, 18);
    const ALPHANUMERIC: (usize, usize) = (33, 17);
    const BYTE: (usize, usize) = (48, 20);
    let class = |b: &u8| match b {
        b'0'..=b'9' => DIGIT,
        b'A'..=b'Z' | b' ' | b'$' | b'%' | b'*' | b'+' | b'-' | b'.' | b'/' | b':' => ALPHANUMERIC,
        _ => BYTE,
    };
    // The most demanding character decides the header and the limit reported.
    let (cost, header) = data.iter().map(class).max().unwrap_or(BYTE);
    let available = (QR_MAX_BITS[ec.index()] - header) * 6;
    // The length comes first: the sum over any amount of data could overflow
    // on x86.
    let needed = || data.iter().map(|b| class(b).0).sum::<usize>();
    if data.len() > QR_MAX_DATA || needed() > available {
        return Err(EscPosError::TooLong {
            what: "QR data at this error correction level",
            len: data.len(),
            max: available / cost,
        });
    }
    Ok(())
}

/// Largest width of the QR code that [`EscPos::qr`] prints for the same
/// arguments. Fails exactly when `qr` does.
///
/// Computed for byte mode. A printer that packs digits or capital letters
/// more tightly may print a smaller code.
pub fn qr_width(
    data: &[u8],
    module_size: u8,
    ec: QrErrorCorrection,
) -> Result<SymbolWidth, EscPosError> {
    check_qr_data(data, ec)?;
    let version = QR_BYTE_CAPACITY
        .iter()
        .position(|row| usize::from(row[ec.index()]) >= data.len())
        // More than byte mode holds: only the largest code can take it.
        .map_or(40, |index| index + 1);
    let modules = u32::try_from(17 + 4 * version).unwrap_or(u32::MAX);
    Ok(SymbolWidth {
        dots: modules * u32::from(module_size.clamp(1, QR_MAX_MODULE)),
    })
}

/// The largest module size (1 to 16) at which the QR code fits `paper_dots`,
/// `None` when it is too wide even at the smallest.
pub fn largest_qr_module(
    data: &[u8],
    ec: QrErrorCorrection,
    paper_dots: u32,
) -> Result<Option<u8>, EscPosError> {
    let modules = qr_width(data, 1, ec)?.dots();
    let size = u8::try_from(paper_dots / modules).unwrap_or(QR_MAX_MODULE);
    Ok((size > 0).then_some(size.min(QR_MAX_MODULE)))
}

/// Layout of a PDF417 code for [`EscPos::pdf417`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pdf417 {
    /// Data columns, 1 to 30; 0 lets the printer choose them for the print
    /// area.
    pub columns: u8,
    /// Rows, 3 to 90; 0 lets the printer choose them for the data.
    pub rows: u8,
    /// Module width in dots, 2 to 8.
    pub module_width: u8,
    /// Row height as a multiple of the module width, 2 to 8. 3 to 5 is
    /// recommended for scanning.
    pub row_height: u8,
    /// Error correction level, 0 to 8. Each level doubles the number of
    /// correction codewords, from 2 at level 0 to 512 at level 8.
    pub ec_level: u8,
    /// Leave out the right side of the code. Narrower, but easier to damage.
    pub truncated: bool,
}

impl Default for Pdf417 {
    /// Size chosen by the printer, module width and row height 3 and error
    /// correction level 2.
    fn default() -> Self {
        Pdf417 {
            columns: 0,
            rows: 0,
            module_width: 3,
            row_height: 3,
            ec_level: 2,
            truncated: false,
        }
    }
}

impl Pdf417 {
    /// Most codewords (data and error correction) one code holds.
    const MAX_CODEWORDS: usize = 928;
    /// Most bytes one code holds, reached only by digits at level 0.
    const MAX_DATA: usize = 2710;

    fn check(&self, data: &[u8]) -> Result<(), EscPosError> {
        let range = |what, value: u8, min, max| check_range(what, usize::from(value), min, max);
        range("PDF417 columns", self.columns, 0, 30)?;
        if self.rows != 0 {
            range("PDF417 rows", self.rows, 3, 90)?;
        }
        range("PDF417 module width", self.module_width, 2, 8)?;
        range("PDF417 row height", self.row_height, 2, 8)?;
        range("PDF417 error correction level", self.ec_level, 0, 8)?;
        if data.is_empty() {
            return Err(EscPosError::Empty { what: "PDF417 data" });
        }
        if data.len() > Self::MAX_DATA {
            return Err(EscPosError::TooLong {
                what: "PDF417 data",
                len: data.len(),
                max: Self::MAX_DATA,
            });
        }
        let size = |value: u8, automatic: usize| match value {
            0 => automatic,
            n => usize::from(n),
        };
        let area = size(self.columns, 30) * size(self.rows, 90);
        if self.columns != 0 && self.rows != 0 {
            check_range("PDF417 columns x rows", area, 3, Self::MAX_CODEWORDS)?;
        }
        // The least space any packing of the data needs, in 1/132 codeword:
        // 15 codewords hold 44 digits, one holds two characters of text and
        // five hold six other bytes. One more codeword gives the length.
        let packed: usize = data
            .iter()
            .map(|b| match b {
                b'0'..=b'9' => 45,
                b' '..=b'~' | b'\t' | b'\n' | b'\r' => 66,
                _ => 110,
            })
            .sum();
        let needed = packed.div_ceil(132) + 1 + (2usize << self.ec_level);
        check_range(
            "PDF417 size in codewords (data and error correction)",
            needed,
            1,
            area.min(Self::MAX_CODEWORDS),
        )
    }

    /// Printed width, `None` when the printer chooses the columns: it then
    /// makes the code fit the print area.
    pub fn width(&self) -> Option<SymbolWidth> {
        // Start pattern, left indicator, data columns, then the right
        // indicator and stop pattern, or a single bar when truncated.
        let ends = if self.truncated { 35 } else { 69 };
        (self.columns != 0).then(|| SymbolWidth {
            dots: (17 * u32::from(self.columns) + ends) * u32::from(self.module_width),
        })
    }
}

/// Builder that accumulates ESC/POS bytes.
#[derive(Debug, Default, Clone)]
pub struct EscPos {
    buf: Vec<u8>,
}

impl EscPos {
    pub fn new() -> Self {
        Self::default()
    }

    /// Finished byte stream.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Append arbitrary bytes (e.g. a pre-built command block).
    pub fn raw(&mut self, data: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(data);
        self
    }

    /// `ESC @` - reset the printer.
    pub fn init(&mut self) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'@']);
        self
    }

    /// Print text as its raw UTF-8 bytes. Only ASCII prints as written: the
    /// printer reads every other byte in its current code page or as half of
    /// a Chinese character. Use [`EscPos::text_encoded`] for text a user
    /// typed.
    pub fn text(&mut self, text: &str) -> &mut Self {
        self.buf.extend_from_slice(text.as_bytes());
        self
    }

    /// Print `text` in the printer's code pages.
    ///
    /// ASCII text gives the same bytes as [`EscPos::text`]. Other characters
    /// are encoded by [`codepage::encode_text`], which leaves Chinese mode
    /// (`FS .`) and selects the code pages they need (`ESC t`). Both stay
    /// selected until the next `ESC @`. Fails with
    /// [`EscPosError::Unprintable`] when a character is in none of the pages,
    /// for example Chinese, or is a control code other than tab and line feed.
    ///
    /// The page numbers are those of Rongta's command set and tool. The
    /// printed characters have not been checked on the RP332.
    pub fn text_encoded(&mut self, text: &str) -> Result<&mut Self, EscPosError> {
        let encoded = codepage::encode_text(text).map_err(EscPosError::Unprintable)?;
        self.buf.extend_from_slice(&encoded);
        Ok(self)
    }

    /// Print text followed by a line feed. Raw bytes, see [`EscPos::text`].
    pub fn line(&mut self, text: &str) -> &mut Self {
        self.text(text).feed(1)
    }

    /// `LF` repeated `n` times.
    pub fn feed(&mut self, n: u8) -> &mut Self {
        for _ in 0..n {
            self.buf.push(b'\n');
        }
        self
    }

    /// `ESC d n` - print and feed `n` lines.
    pub fn feed_lines(&mut self, n: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'd', n]);
        self
    }

    /// `ESC J n` - print and feed by `n` dots.
    pub fn feed_dots(&mut self, n: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'J', n]);
        self
    }

    /// `ESC a n` - set alignment.
    pub fn align(&mut self, align: Align) -> &mut Self {
        let n = match align {
            Align::Left => 0,
            Align::Center => 1,
            Align::Right => 2,
        };
        self.buf.extend_from_slice(&[ESC, b'a', n]);
        self
    }

    /// `ESC E n` - bold on/off.
    pub fn bold(&mut self, on: bool) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'E', u8::from(on)]);
        self
    }

    /// `ESC - n` - underline (0 = off, 1 = 1-dot, 2 = 2-dot).
    pub fn underline(&mut self, thickness: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'-', thickness.min(2)]);
        self
    }

    /// `ESC 4` / `ESC 5` - italic on/off.
    pub fn italic(&mut self, on: bool) -> &mut Self {
        self.buf.push(ESC);
        self.buf.push(if on { b'4' } else { b'5' });
        self
    }

    /// `GS ! n` - character size, width/height multipliers 1..=8. The width
    /// is in the high half of `n`.
    pub fn size(&mut self, width: u8, height: u8) -> &mut Self {
        let w = width.clamp(1, 8) - 1;
        let h = height.clamp(1, 8) - 1;
        self.buf.extend_from_slice(&[GS, b'!', (w << 4) | h]);
        self
    }

    /// `ESC M n` - font selection (0 = A, 1 = B).
    pub fn font(&mut self, font: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'M', font.min(1)]);
        self
    }

    /// `FS &` / `FS .` - enable/disable Chinese character mode.
    pub fn chinese_mode(&mut self, on: bool) -> &mut Self {
        if on {
            self.buf.extend_from_slice(&[FS, b'&']);
        } else {
            self.buf.extend_from_slice(&[FS, b'.']);
        }
        self
    }

    /// `GS B n` - white/black inverse printing.
    pub fn inverse(&mut self, on: bool) -> &mut Self {
        self.buf.extend_from_slice(&[GS, b'B', u8::from(on)]);
        self
    }

    /// `ESC t n` - select code page.
    pub fn code_page(&mut self, page: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b't', page]);
        self
    }

    /// `ESC 3 n` - line spacing in dots.
    pub fn line_spacing(&mut self, dots: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'3', dots]);
        self
    }

    /// `GS V m` - cut paper.
    pub fn cut(&mut self, mode: CutMode) -> &mut Self {
        match mode {
            CutMode::Full => self.buf.extend_from_slice(&[GS, b'V', 0]),
            CutMode::Partial => self.buf.extend_from_slice(&[GS, b'V', 1]),
        }
        self
    }

    /// `GS V m n` - feed `n` dots before cutting.
    pub fn feed_and_cut(&mut self, mode: CutMode, feed: u8) -> &mut Self {
        let m = match mode {
            CutMode::Full => 65,
            CutMode::Partial => 66,
        };
        self.buf.extend_from_slice(&[GS, b'V', m, feed]);
        self
    }

    /// `ESC p m t1 t2` - kick the cash drawer, with the raw times of the
    /// command: each unit is 2 ms. `pin` is the connector pin, 5 for the
    /// second drawer; any other number selects pin 2.
    /// [`EscPos::drawer_pulse`] takes milliseconds.
    pub fn kick_drawer(&mut self, pin: u8, t1: u8, t2: u8) -> &mut Self {
        let m = if pin == 5 { 1 } else { 0 };
        self.buf.extend_from_slice(&[ESC, b'p', m, t1, t2]);
        self
    }

    /// `ESC p m t1 t2` - open the cash drawer with a pulse of `on_ms`
    /// milliseconds, followed by a pause of `off_ms`, each 2 to 510 and
    /// rounded up to the command's 2 ms steps. On error nothing is appended.
    ///
    /// `Pin2`, 50 and 510 give the bytes that the Windows queue setting sends.
    pub fn drawer_pulse(
        &mut self,
        pin: DrawerPin,
        on_ms: u16,
        off_ms: u16,
    ) -> Result<&mut Self, EscPosError> {
        let step = |what, ms: u16| {
            check_range(what, usize::from(ms), 2, 510)?;
            // At most 255 after the check.
            Ok(ms.div_ceil(2) as u8)
        };
        let t1 = step("drawer pulse time (ms)", on_ms)?;
        let t2 = step("drawer pause time (ms)", off_ms)?;
        let pin = match pin {
            DrawerPin::Pin2 => 2,
            DrawerPin::Pin5 => 5,
        };
        Ok(self.kick_drawer(pin, t1, t2))
    }

    /// `ESC B n t` - buzzer with unchecked values. Rongta documents 1 to 9 for
    /// both, see [`EscPos::beep`].
    pub fn buzzer(&mut self, times: u8, duration: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'B', times, duration]);
        self
    }

    /// `ESC B n t` - beep `times` times, each for `duration` units. Both must
    /// be 1 to 9; on error nothing is appended.
    ///
    /// Source: Rongta's command set. The sources disagree on the unit: a
    /// POS-80XX programmer manual says 50 ms, the buzzer dialog of Rongta's
    /// PrinterTool 100 ms. Not tested on the RP332.
    pub fn beep(&mut self, times: u8, duration: u8) -> Result<&mut Self, EscPosError> {
        check_range("number of beeps", usize::from(times), 1, 9)?;
        check_range("beep duration", usize::from(duration), 1, 9)?;
        Ok(self.buzzer(times, duration))
    }

    /// `GS H n` and `GS f n` - readable text for the barcodes that follow, in
    /// force until `ESC @`. Without it a barcode prints no text.
    ///
    /// Source: Rongta's RP80 command set. Not tested on the RP332.
    pub fn barcode_text(&mut self, text: BarcodeText) -> &mut Self {
        let position = match text.position {
            BarcodeTextPosition::None => 0,
            BarcodeTextPosition::Above => 1,
            BarcodeTextPosition::Below => 2,
            BarcodeTextPosition::AboveAndBelow => 3,
        };
        let font = match text.font {
            BarcodeTextFont::A => 0,
            BarcodeTextFont::B => 1,
        };
        self.buf
            .extend_from_slice(&[GS, b'H', position, GS, b'f', font]);
        self
    }

    /// `GS k m n d1..dn` - print a barcode (function B, length-prefixed).
    ///
    /// The data is validated for the symbology first; on error nothing is
    /// appended. `height` is in dots (minimum 1), `width` the module width in
    /// dots, limited to 2..=6. The printer prints nothing when the barcode is
    /// wider than the print area: check [`barcode_width`] before sending.
    /// Send [`EscPos::barcode_text`] first for readable text.
    pub fn barcode(
        &mut self,
        kind: BarcodeKind,
        data: &[u8],
        height: u8,
        width: u8,
    ) -> Result<&mut Self, EscPosError> {
        let encoded = kind.encode_data(data)?;
        let len = u8::try_from(encoded.len()).expect("length checked by encode_data");
        // Set height and module width first.
        self.buf.extend_from_slice(&[GS, b'h', height.max(1)]);
        self.buf.extend_from_slice(&[GS, b'w', barcode_module(width)]);
        self.buf
            .extend_from_slice(&[GS, b'k', kind.function_b_id(), len]);
        self.buf.extend_from_slice(&encoded);
        Ok(self)
    }

    /// `GS ( k` - print a QR code (model 2).
    ///
    /// Fails with nothing appended when `data` is empty or when no QR code
    /// can hold it at level `ec` (at most [`QR_MAX_DATA`] bytes, often much
    /// less). `module_size` is limited to 1..=16. Check [`qr_width`] before
    /// sending: what the printer does with a code wider than the print area is
    /// not documented by Rongta and not tested.
    pub fn qr(
        &mut self,
        data: &[u8],
        module_size: u8,
        ec: QrErrorCorrection,
    ) -> Result<&mut Self, EscPosError> {
        check_qr_data(data, ec)?;
        // Cannot fail: check_qr_data allows at most QR_MAX_DATA bytes.
        let [p_l, p_h] = u16::try_from(data.len() + 3)
            .expect("QR length bounded by QR_MAX_DATA")
            .to_le_bytes();
        let ec_byte = match ec {
            QrErrorCorrection::Low => 48,
            QrErrorCorrection::Medium => 49,
            QrErrorCorrection::Quartile => 50,
            QrErrorCorrection::High => 51,
        };
        // Model
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 4, 0, 49, 65, 50, 0]);
        // Module size
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 67, module_size.clamp(1, QR_MAX_MODULE)]);
        // Error correction
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 69, ec_byte]);
        // Store data
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', p_l, p_h, 49, 80, 48]);
        self.buf.extend_from_slice(data);
        // Print
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 81, 48]);
        Ok(self)
    }

    /// `GS ( k` with cn = 48 - print a PDF417 code.
    ///
    /// `layout` and the size of `data` are checked first; on error nothing is
    /// appended. Data that cannot fit any packing is refused, but the printer
    /// may pack less tightly. What it prints then, or for a code wider than
    /// the print area ([`Pdf417::width`]), is not known.
    ///
    /// Source: functions 65 to 70, 80 and 81 of the ESC/POS specification, as
    /// listed in a POS-80XX programmer manual. Rongta documents no PDF417 for
    /// the RP332, and it has not been tested there. The command table of
    /// Rongta's PrinterTool also has `GS Z` and `ESC Z`, an older pair for 2D
    /// codes, which some firmware may expect instead.
    pub fn pdf417(&mut self, data: &[u8], layout: &Pdf417) -> Result<&mut Self, EscPosError> {
        layout.check(data)?;
        for (function, value) in [
            (65, layout.columns),
            (66, layout.rows),
            (67, layout.module_width),
            (68, layout.row_height),
        ] {
            self.buf
                .extend_from_slice(&[GS, b'(', b'k', 3, 0, 48, function, value]);
        }
        // m = 48: the error correction is given as a level, not a ratio.
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 4, 0, 48, 69, 48, 48 + layout.ec_level]);
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 48, 70, u8::from(layout.truncated)]);
        let [p_l, p_h] = u16::try_from(data.len() + 3)
            .expect("PDF417 length bounded by Pdf417::check")
            .to_le_bytes();
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', p_l, p_h, 48, 80, 48]);
        self.buf.extend_from_slice(data);
        self.buf
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 48, 81, 48]);
        Ok(self)
    }

    /// `GS v 0` - print one raster bitmap block.
    ///
    /// `data` holds `height` rows of `width_bytes` bytes, MSB first. The
    /// width must be 1..=[`RASTER_MAX_WIDTH_BYTES`], the height
    /// 1..=[`RASTER_MAX_ROWS`] and `data.len()` exactly `width_bytes *
    /// height`; on error nothing is appended. Use [`EscPos::raster_image`]
    /// for images of arbitrary height.
    pub fn raster(
        &mut self,
        width_bytes: u16,
        height: u16,
        data: &[u8],
    ) -> Result<&mut Self, EscPosError> {
        check_range(
            "raster width (bytes)",
            usize::from(width_bytes),
            1,
            usize::from(RASTER_MAX_WIDTH_BYTES),
        )?;
        check_range(
            "raster height (rows)",
            usize::from(height),
            1,
            usize::from(RASTER_MAX_ROWS),
        )?;
        let expected = usize::from(width_bytes) * usize::from(height);
        if data.len() != expected {
            return Err(EscPosError::LengthMismatch {
                what: "raster data",
                expected,
                actual: data.len(),
            });
        }
        self.push_raster_block(width_bytes, height, data);
        Ok(self)
    }

    /// Print a raster image of any height as consecutive `GS v 0` bands of
    /// at most [`RASTER_BAND_ROWS`] rows.
    ///
    /// `data` holds whole rows of `width_bytes` bytes, MSB first; its length
    /// must be a non-zero multiple of `width_bytes`. On error nothing is
    /// appended.
    ///
    /// The pixels are sent unchanged even when they contain a real-time
    /// command such as `DLE DC4` (cash drawer). Rongta's command set warns
    /// that the printer may execute those anywhere in the data. The RP332
    /// ignored them inside `FS q`; inside `GS v 0`, which every Windows page
    /// uses as well, this was not tested.
    pub fn raster_image(
        &mut self,
        width_bytes: u16,
        data: &[u8],
    ) -> Result<&mut Self, EscPosError> {
        check_range(
            "raster width (bytes)",
            usize::from(width_bytes),
            1,
            usize::from(RASTER_MAX_WIDTH_BYTES),
        )?;
        if data.is_empty() {
            return Err(EscPosError::Empty {
                what: "raster data",
            });
        }
        let row = usize::from(width_bytes);
        if !data.len().is_multiple_of(row) {
            return Err(EscPosError::LengthMismatch {
                what: "raster data (whole rows)",
                expected: data.len().next_multiple_of(row),
                actual: data.len(),
            });
        }
        for band in data.chunks(row * usize::from(RASTER_BAND_ROWS)) {
            let rows =
                u16::try_from(band.len() / row).expect("band height bounded by RASTER_BAND_ROWS");
            self.push_raster_block(width_bytes, rows, band);
        }
        Ok(self)
    }

    fn push_raster_block(&mut self, width_bytes: u16, height: u16, data: &[u8]) {
        let [x_l, x_h] = width_bytes.to_le_bytes();
        let [y_l, y_h] = height.to_le_bytes();
        self.buf
            .extend_from_slice(&[GS, b'v', b'0', 0, x_l, x_h, y_l, y_h]);
        self.buf.extend_from_slice(data);
    }

    /// `ESC * m nL nH d1..dk` - print one line of a column bitmap.
    ///
    /// `mode` is 0/1 (8-dot single/double density, one byte per column) or
    /// 32/33 (24-dot single/double density, three bytes per column).
    /// `width_dots` must be 1..=[`COLUMN_BITMAP_MAX_DOTS`] and `data.len()`
    /// must match the mode; on error nothing is appended.
    pub fn column_bitmap(
        &mut self,
        mode: u8,
        width_dots: u16,
        data: &[u8],
    ) -> Result<&mut Self, EscPosError> {
        let bytes_per_column = match mode {
            0 | 1 => 1,
            32 | 33 => 3,
            other => {
                return Err(EscPosError::OutOfRange {
                    what: "column bitmap mode",
                    value: usize::from(other),
                    min: 0,
                    max: 33,
                })
            }
        };
        check_range(
            "column bitmap width (dots)",
            usize::from(width_dots),
            1,
            usize::from(COLUMN_BITMAP_MAX_DOTS),
        )?;
        let expected = usize::from(width_dots) * bytes_per_column;
        if data.len() != expected {
            return Err(EscPosError::LengthMismatch {
                what: "column bitmap data",
                expected,
                actual: data.len(),
            });
        }
        let [n_l, n_h] = width_dots.to_le_bytes();
        self.buf.extend_from_slice(&[ESC, b'*', mode, n_l, n_h]);
        self.buf.extend_from_slice(data);
        Ok(self)
    }

    /// Query printer status with `DLE EOT n`.
    pub fn status_request(&mut self, n: u8) -> &mut Self {
        self.buf.extend_from_slice(&[crate::DLE, 4, n.clamp(1, 4)]);
        self
    }

    /// Query status with `GS r n`: 1 or 49 is the paper sensor. Some models
    /// also answer 2 or 50, the drawer connector. The answer does not have the
    /// fixed bits of a `DLE EOT` answer, so [`crate::StatusReport`] cannot
    /// hold it, and one POS-80XX manual limits the command to the serial
    /// interface. Use [`EscPos::status_request`] over USB.
    pub fn status_request_gs(&mut self, n: u8) -> &mut Self {
        self.buf.extend_from_slice(&[GS, b'r', n]);
        self
    }

    /// `ESC v` - transmit printer status (legacy).
    pub fn status_request_legacy(&mut self) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'v']);
        self
    }

    /// `ESC c 5 n` - enable/disable the panel buttons.
    pub fn panel_buttons(&mut self, enabled: bool) -> &mut Self {
        self.buf
            .extend_from_slice(&[ESC, b'c', b'5', u8::from(!enabled)]);
        self
    }

    /// `GS ( A` style test print invocation (ESC/POS self test).
    pub fn self_test(&mut self) -> &mut Self {
        self.buf.extend_from_slice(&[GS, b'(', b'A', 2, 0, 0, 2]);
        self
    }

    /// `FS p n m` (1C 70 n m) - print NV bit image `n` in mode `m`.
    ///
    /// Source: Rongta "RP80 Command Set", p27-28 (www.rongtatech.com).
    /// Range 1 <= n <= 255, m in 0-3 or 48-51 (normal, double width,
    /// double height, quadruple). The printer ignores it when image `n` is
    /// not defined, and in standard mode only acts with an empty print
    /// buffer. RP332 support is not documented by Rongta (RP80 document).
    ///
    /// A test of the "Print stored logo" button confirmed mode 0 on the
    /// RP332. The other modes have not been confirmed on that model.
    ///
    /// Page mode (`ESC L` / `ESC S`, RP80 Command Set p54-55) is NOT
    /// supported on the RP332: in a test, the RP332 printed a line that
    /// page mode should have discarded. Its encoders were removed.
    pub fn nv_image(&mut self, n: u8, mode: u8) -> Result<&mut Self, EscPosError> {
        if n == 0 {
            return Err(EscPosError::OutOfRange {
                what: "NV image number",
                value: 0,
                min: 1,
                max: 255,
            });
        }
        if !matches!(mode, 0..=3 | 48..=51) {
            return Err(EscPosError::OutOfRange {
                what: "NV image mode",
                value: usize::from(mode),
                min: 0,
                max: 3,
            });
        }
        self.buf.extend_from_slice(&[FS, b'p', n, mode]);
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_basic_sequence() {
        let mut p = EscPos::new();
        p.init()
            .align(Align::Center)
            .bold(true)
            .line("Hello")
            .cut(CutMode::Partial);
        let bytes = p.into_bytes();
        assert_eq!(&bytes[..2], &[ESC, b'@']);
        assert!(bytes.windows(3).any(|w| w == [ESC, b'a', 1]));
        assert!(bytes.windows(3).any(|w| w == [ESC, b'E', 1]));
        assert!(bytes.ends_with(&[GS, b'V', 1]));
    }

    #[test]
    fn qr_uses_length_prefixed_blocks() {
        let mut p = EscPos::new();
        p.qr(b"abc", 4, QrErrorCorrection::Medium).unwrap();
        let b = p.as_bytes();
        // every GS ( k block: 4 + len bytes following the length field
        let mut i = 0;
        let mut blocks = 0;
        while i + 5 <= b.len() {
            assert_eq!(&b[i..i + 3], &[GS, b'(', b'k']);
            let len = b[i + 3] as usize | ((b[i + 4] as usize) << 8);
            i += 5 + len;
            blocks += 1;
        }
        assert_eq!(i, b.len());
        assert_eq!(blocks, 5);
    }

    #[test]
    fn qr_rejects_oversized_and_empty_payloads() {
        let mut p = EscPos::new();
        for len in [QR_MAX_DATA + 1, 65_533, 65_535, 70_000] {
            let err = p
                .qr(&vec![b'a'; len], 4, QrErrorCorrection::Low)
                .unwrap_err();
            assert!(matches!(err, EscPosError::TooLong { .. }));
        }
        assert!(p.qr(b"", 4, QrErrorCorrection::Low).is_err());
        assert!(p.is_empty(), "failed builders must not append");

        p.qr(&[b'7'; QR_MAX_DATA], 4, QrErrorCorrection::Low)
            .unwrap();
        let store = [GS, b'(', b'k', 0xB4, 0x1B, 49, 80, 48]; // 7092 = 0x1BB4
        assert!(p.as_bytes().windows(8).any(|w| w == store));
    }

    #[test]
    fn raster_header() {
        let mut p = EscPos::new();
        p.raster(2, 3, &[0xFF; 6]).unwrap();
        assert_eq!(&p.as_bytes()[..8], &[GS, b'v', b'0', 0, 2, 0, 3, 0]);
        assert_eq!(p.len(), 8 + 6);
    }

    #[test]
    fn raster_validates_dimensions_and_length() {
        let mut p = EscPos::new();
        assert!(matches!(
            p.raster(2, 3, &[0; 5]),
            Err(EscPosError::LengthMismatch {
                expected: 6,
                actual: 5,
                ..
            })
        ));
        assert!(p.raster(2, 3, &[0; 7]).is_err());
        assert!(p.raster(0, 1, &[]).is_err());
        assert!(p.raster(129, 1, &[0; 129]).is_err());
        assert!(p.raster(1, 0, &[]).is_err());
        // 2303 rows is the last height with a `yH` of 8.
        assert!(p.raster(1, 2304, &[0; 2304]).is_err());
        assert!(p.is_empty());
        p.raster(1, 2303, &[0; 2303]).unwrap();
        assert_eq!(p.as_bytes()[6..8], [0xFF, 0x08]);
    }

    #[test]
    fn raster_image_splits_into_bands() {
        let width = 72u16;
        let rows = 65_600usize; // would truncate to 64 as u16
        let data = vec![0xAAu8; usize::from(width) * rows];
        let mut p = EscPos::new();
        p.raster_image(width, &data).unwrap();
        let b = p.as_bytes();
        let mut i = 0;
        let mut total_rows = 0usize;
        let mut bands = 0;
        while i < b.len() {
            assert_eq!(&b[i..i + 4], &[GS, b'v', b'0', 0]);
            let x = usize::from(u16::from_le_bytes([b[i + 4], b[i + 5]]));
            let y = usize::from(u16::from_le_bytes([b[i + 6], b[i + 7]]));
            assert_eq!(x, usize::from(width));
            assert!((1..=usize::from(RASTER_BAND_ROWS)).contains(&y));
            i += 8 + x * y;
            total_rows += y;
            bands += 1;
        }
        assert_eq!(i, b.len());
        assert_eq!(total_rows, rows);
        assert_eq!(bands, rows.div_ceil(usize::from(RASTER_BAND_ROWS)));

        let mut p = EscPos::new();
        assert!(p.raster_image(3, &[0; 7]).is_err());
        assert!(p.raster_image(3, &[]).is_err());
        assert!(p.is_empty());
    }

    #[test]
    fn column_bitmap_checks_mode_and_length() {
        let mut p = EscPos::new();
        p.column_bitmap(0, 4, &[1, 2, 3, 4]).unwrap();
        assert_eq!(p.as_bytes(), &[ESC, b'*', 0, 4, 0, 1, 2, 3, 4]);
        let mut p = EscPos::new();
        p.column_bitmap(33, 2, &[0; 6]).unwrap();
        assert_eq!(p.len(), 5 + 6);
        let mut p = EscPos::new();
        assert!(p.column_bitmap(33, 2, &[0; 2]).is_err());
        assert!(p.column_bitmap(2, 2, &[0; 2]).is_err());
        assert!(p.column_bitmap(0, 0, &[]).is_err());
        assert!(p.column_bitmap(0, 1024, &[0; 1024]).is_err());
        assert!(p.is_empty());
    }

    #[test]
    fn code128_uses_function_b_with_length() {
        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Code128, b"{B123", 50, 2).unwrap();
        let b = p.as_bytes();
        assert_eq!(
            &b[b.len() - 9..],
            &[GS, b'k', 73, 5, b'{', b'B', b'1', b'2', b'3']
        );
        assert_eq!(&b[..6], &[GS, b'h', 50, GS, b'w', 2]);
    }

    #[test]
    fn code128_without_code_set_gets_set_b() {
        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Code128, b"a{b", 50, 2).unwrap();
        let b = p.as_bytes();
        assert_eq!(
            &b[6..],
            &[GS, b'k', 73, 6, b'{', b'B', b'a', b'{', b'{', b'b']
        );
        assert!(p.barcode(BarcodeKind::Code128, b"\x01", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Code128, b"{C", 50, 2).is_err());
    }

    #[test]
    fn code93_and_classic_symbologies_use_function_b() {
        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Code93, b"AB\x00C", 0, 9).unwrap();
        let b = p.as_bytes();
        // height 0 is raised to 1, the width limited to 6
        assert_eq!(
            b,
            &[GS, b'h', 1, GS, b'w', 6, GS, b'k', 72, 4, b'A', b'B', 0, b'C']
        );

        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Ean13, b"400638133393", 80, 3)
            .unwrap();
        assert_eq!(&p.as_bytes()[6..10], &[GS, b'k', 67, 12]);
    }

    #[test]
    fn nv_image_exact_bytes_and_ranges() {
        // RP80 Command Set p28: FS p n m = 1C 70 n m.
        let mut p = EscPos::new();
        p.nv_image(1, 0).unwrap();
        p.nv_image(255, 51).unwrap();
        p.nv_image(7, 3).unwrap();
        p.nv_image(2, 48).unwrap();
        assert_eq!(
            p.as_bytes(),
            &[
                0x1C, 0x70, 0x01, 0x00, 0x1C, 0x70, 0xFF, 0x33, 0x1C, 0x70, 0x07, 0x03, 0x1C,
                0x70, 0x02, 0x30
            ]
        );
        let mut q = EscPos::new();
        assert!(q.nv_image(0, 0).is_err());
        for bad in [4u8, 5, 47, 52, 255] {
            assert!(q.nv_image(1, bad).is_err(), "mode {bad} must be refused");
        }
        assert!(q.is_empty());
    }

    #[test]
    fn barcode_rejects_invalid_data() {
        let mut p = EscPos::new();
        assert!(p.barcode(BarcodeKind::UpcA, b"12345", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::UpcA, b"1234567890a", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::UpcE, b"1234567", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Ean8, b"123", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Itf, b"123", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Code39, b"abc", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Codabar, b"", 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Code93, &[0x80], 50, 2).is_err());
        assert!(p.barcode(BarcodeKind::Code93, &[b'A'; 256], 50, 2).is_err());
        assert!(p
            .barcode(BarcodeKind::Code128, &[b'A'; 254], 50, 2)
            .is_err()); // 256 with {B
        assert!(p.is_empty());
        assert!(p.barcode(BarcodeKind::Code128, &[b'A'; 253], 50, 2).is_ok());
    }

    /// The `n d1..dn` part of the barcode command for `data`.
    fn barcode_data(kind: BarcodeKind, data: &[u8]) -> Result<Vec<u8>, EscPosError> {
        let mut p = EscPos::new();
        p.barcode(kind, data, 50, 2)?;
        let bytes = p.into_bytes();
        assert_eq!(usize::from(bytes[9]), bytes.len() - 10);
        Ok(bytes[10..].to_vec())
    }

    #[test]
    fn module_width_stays_in_the_documented_range() {
        for (width, sent) in [(0, 2), (1, 2), (2, 2), (6, 6), (7, 6)] {
            let mut p = EscPos::new();
            p.barcode(BarcodeKind::Code39, b"A", 50, width).unwrap();
            assert_eq!(p.as_bytes()[3..6], [GS, b'w', sent], "width {width}");
        }
    }

    #[test]
    fn check_digits_are_verified() {
        for (kind, right, wrong, digit) in [
            (BarcodeKind::Ean13, "4006381333931", "4006381333930", '1'),
            (BarcodeKind::Ean13, "5901234123457", "5901234123450", '7'),
            (BarcodeKind::Ean8, "73513537", "73513530", '7'),
            (BarcodeKind::UpcA, "036000291452", "036000291450", '2'),
            (BarcodeKind::UpcE, "04252614", "04252610", '4'),
            (BarcodeKind::UpcE, "042100005264", "042100005260", '4'),
        ] {
            let error = barcode_data(kind, wrong.as_bytes()).unwrap_err();
            let expected = EscPosError::WrongCheckDigit { kind, expected: digit, found: '0' };
            assert_eq!(error, expected, "{wrong}");
            assert!(error.to_string().contains(&format!("must be {digit}, not 0")));
            assert_eq!(kind.with_check_digit(right).unwrap(), right);
            assert!(kind.with_check_digit(wrong).is_err());
            // The short form is sent as typed; the printer adds the digit.
            let short = &right[..right.len() - 1];
            assert_eq!(kind.with_check_digit(short).unwrap(), right);
            assert!(barcode_data(kind, short.as_bytes()).is_ok());
        }
        assert_eq!(barcode_data(BarcodeKind::Ean13, b"400638133393").unwrap(), b"400638133393");
        assert_eq!(barcode_data(BarcodeKind::Ean8, b"73513537").unwrap(), b"73513537");
        // A check digit of 0, where 10 - 0 would give 10.
        assert_eq!(BarcodeKind::Ean8.with_check_digit("0000000").unwrap(), "00000000");
        // Symbologies without one: validated, then unchanged.
        assert_eq!(BarcodeKind::Itf.with_check_digit("1234").unwrap(), "1234");
        assert!(BarcodeKind::Itf.with_check_digit("123").is_err());
    }

    #[test]
    fn upc_e_is_sent_as_its_upc_a_number() {
        for (six, number) in [
            ("425261", "04210000526"),
            ("123450", "01200000345"),
            ("123453", "01230000045"),
            ("123454", "01234000005"),
            ("123457", "01234500007"),
        ] {
            let sent = |data: &str| barcode_data(BarcodeKind::UpcE, data.as_bytes()).unwrap();
            assert_eq!(sent(six), number.as_bytes());
            assert_eq!(sent(&format!("0{six}")), number.as_bytes());
            let full = BarcodeKind::UpcE.with_check_digit(six).unwrap();
            assert_eq!((full.len(), &full[..7]), (8, format!("0{six}").as_str()));
            assert_eq!(sent(&full), number.as_bytes());
            // The long forms are sent as typed.
            assert_eq!(sent(number), number.as_bytes());
            let long = BarcodeKind::UpcE.with_check_digit(number).unwrap();
            assert_eq!(sent(&long), long.as_bytes());
            assert_eq!(long.chars().last(), full.chars().last());
        }
        // Every six digit code expands to a number that has a UPC-E form.
        for n in (0..1_000_000).step_by(37) {
            let number = expand_upc_e(format!("{n:06}").as_bytes());
            assert!(has_upc_e_form(&number), "{n:06}");
        }
        assert!(barcode_data(BarcodeKind::UpcE, b"01234567890").is_err());
        assert!(barcode_data(BarcodeKind::UpcE, b"036000291452").is_err());
        assert!(barcode_data(BarcodeKind::UpcE, b"12345").is_err());
    }

    #[test]
    fn code39_start_and_stop_characters() {
        assert_eq!(barcode_data(BarcodeKind::Code39, b"AB 12").unwrap(), b"AB 12");
        assert_eq!(barcode_data(BarcodeKind::Code39, b"*AB*").unwrap(), b"AB");
        for bad in [&b"12*34"[..], b"*", b"**", b"*AB", b"***"] {
            assert!(barcode_data(BarcodeKind::Code39, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn codabar_needs_start_and_stop_characters() {
        assert_eq!(barcode_data(BarcodeKind::Codabar, b"A12-34B").unwrap(), b"A12-34B");
        assert_eq!(barcode_data(BarcodeKind::Codabar, b"a123b").unwrap(), b"A123B");
        for bad in [&b"123456"[..], b"1A2B3", b"A", b"AB", b"A12", b"A1B2C", b"A1E"] {
            assert!(barcode_data(BarcodeKind::Codabar, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn code128_code_set_c_sends_one_byte_per_digit_pair() {
        // The example "No. 123456" of Rongta's RP80 command set.
        assert_eq!(
            barcode_data(BarcodeKind::Code128, b"{BNo.{C123456").unwrap(),
            [123, 66, 78, 111, 46, 123, 67, 12, 34, 56]
        );
        assert_eq!(barcode_data(BarcodeKind::Code128, b"{C0099").unwrap(), [123, 67, 0, 99]);
        // FNC1 (GS1-128) and a change of set inside the data.
        assert_eq!(
            barcode_data(BarcodeKind::Code128, b"{C{101{B2x").unwrap(),
            [123, 67, 123, 49, 1, 123, 66, b'2', b'x']
        );
    }

    #[test]
    fn code128_selectors_are_validated() {
        for (data, sent) in [
            (&b"{AAB\x01"[..], &b"{AAB\x01"[..]),
            (b"{Ba{{b", b"{Ba{{b"),
            (b"{AA{SbC", b"{AA{SbC"),
            (b"{Ba{S\x01", b"{Ba{S\x01"),
            (b"{AA{S{{", b"{AA{S{{"),
            (b"{B{3x", b"{B{3x"),
            // The active set is not selected a second time.
            (b"{Bab{Bcd", b"{Babcd"),
        ] {
            assert_eq!(barcode_data(BarcodeKind::Code128, data).unwrap(), sent, "{data:?}");
        }
        for bad in [
            &b"{Aabc"[..], b"{B\x01", b"{Bab{x", b"{Bab{", b"{B{", b"{B{C", b"{ABC}", b"{A", b"{A{{",
            b"{C1", b"{C123", b"{C12a4", b"{CABC", b"{C12{2", b"{C12{S3", b"{C12{{", b"{B{S", b"{B{Sa",
            b"{B{1", b"{A{S\x01", b"", b"caf\xC3\xA9",
        ] {
            assert!(barcode_data(BarcodeKind::Code128, bad).is_err(), "{bad:?}");
        }
        // `{{` is allowed in set B only, so the reason has to be the set.
        let reason = |data: &[u8]| barcode_data(BarcodeKind::Code128, data).unwrap_err().to_string();
        assert!(reason(b"{A{{").contains("code set A has no"), "{}", reason(b"{A{{"));
        // Digit pairs count once: 506 digits still fit the length byte.
        let mut long = b"{C".to_vec();
        long.extend([b'1'; 506]);
        assert_eq!(barcode_data(BarcodeKind::Code128, &long).unwrap().len(), 255);
        long.extend(b"11");
        assert!(barcode_data(BarcodeKind::Code128, &long).is_err());
    }

    #[test]
    fn code128_length_error_counts_the_typed_characters() {
        let error = |data: &[u8]| barcode_data(BarcodeKind::Code128, data).unwrap_err().to_string();
        assert_eq!(error(&[b'A'; 254]), "barcode data is 254 bytes, the maximum is 253");
        let mut braces = vec![b'A'; 250];
        braces.extend(b"{{");
        assert_eq!(error(&braces), "barcode data is 252 bytes, the maximum is 251");
    }

    #[test]
    fn code128_auto_examples() {
        for (text, data) in [
            ("No.123456", "{BNo.{C123456"),
            ("123456", "{C123456"),
            ("12345", "{C1234{B5"),
            ("12", "{C12"),
            ("123", "{B123"),
            ("A12345", "{BA1{C2345"),
            ("1234A", "{C1234{BA"),
            ("a12345b", "{Ba12345b"),
            ("a123456b", "{Ba{C123456{Bb"),
            ("a{1", "{Ba{{1"),
            ("{ABC}", "{B{{ABC}"),
        ] {
            assert_eq!(code128_auto(text).unwrap(), data, "{text}");
        }
        assert!(code128_auto("").is_err());
        assert!(code128_auto("a\nb").is_err());
        assert!(code128_auto("caf\u{e9}").is_err());
    }

    #[test]
    fn code128_auto_is_the_shortest_mix_of_sets_b_and_c() {
        /// Fewest symbol characters for `text`, trying both sets everywhere.
        fn shortest(text: &[u8], set: Option<u8>) -> usize {
            let Some((first, rest)) = text.split_first() else {
                return 0;
            };
            let change = |new: u8| usize::from(set.is_some_and(|s| s != new));
            let mut best = change(b'B') + 1 + shortest(rest, Some(b'B'));
            if first.is_ascii_digit() && rest.first().is_some_and(u8::is_ascii_digit) {
                best = best.min(change(b'C') + 1 + shortest(&rest[1..], Some(b'C')));
            }
            best
        }
        // Every arrangement of digits and letters up to eleven characters.
        for len in 1..=11 {
            for bits in 0..1u32 << len {
                let text: String = (0..len)
                    .map(|i| if bits >> i & 1 == 1 { '5' } else { 'x' })
                    .collect();
                let data = code128_auto(&text).unwrap();
                let width = barcode_width(BarcodeKind::Code128, data.as_bytes(), 2).unwrap();
                let symbols = u32::try_from(shortest(text.as_bytes(), None)).unwrap();
                assert_eq!(width.dots(), (35 + 11 * symbols) * 2, "{text} as {data}");
            }
        }
    }

    #[test]
    fn barcode_widths() {
        let dots = |kind, data: &str, width| {
            barcode_width(kind, data.as_bytes(), width).unwrap().dots()
        };
        assert_eq!(dots(BarcodeKind::Ean13, "4006381333931", 3), 285);
        assert_eq!(dots(BarcodeKind::UpcA, "03600029145", 2), 190);
        assert_eq!(dots(BarcodeKind::Ean8, "7351353", 2), 134);
        assert_eq!(dots(BarcodeKind::UpcE, "425261", 2), 102);
        // Set B at 2 dots: 23 characters just fit 80 mm paper, 24 do not.
        let fits = |kind, n, width, paper| {
            barcode_width(kind, "A".repeat(n).as_bytes(), width).unwrap().fits(paper)
        };
        assert_eq!(dots(BarcodeKind::Code128, &"A".repeat(24), 2), 598);
        assert!(fits(BarcodeKind::Code128, 23, 2, 576) && !fits(BarcodeKind::Code128, 24, 2, 576));
        assert!(fits(BarcodeKind::Code128, 14, 2, 384) && !fits(BarcodeKind::Code128, 15, 2, 384));
        assert_eq!(dots(BarcodeKind::Code128, "{C123456", 2), (35 + 33) * 2);
        // A shift and FNC1 are symbol characters, `{{` is one.
        assert_eq!(dots(BarcodeKind::Code128, "{B{1a{{", 2), (35 + 33) * 2);
        assert_eq!(dots(BarcodeKind::Code39, &"A".repeat(17), 2), 549);
        assert_eq!(dots(BarcodeKind::Code39, &"A".repeat(18), 2), 578);
        assert_eq!(dots(BarcodeKind::Code39, "1234567890", 4), 692);
        // Start 4 thin, digits 3 thin + 2 thick, stop 1 thick + 2 thin.
        assert_eq!(dots(BarcodeKind::Itf, "1234", 2), 8 + 4 * 16 + 9);
        // The thin and thick elements of each `GS w` value.
        for (width, thin, thick) in [(2, 2, 5), (3, 3, 8), (4, 4, 10), (5, 5, 13), (6, 6, 16)] {
            assert_eq!(dots(BarcodeKind::Itf, "12", width), 12 * thin + 5 * thick, "{width}");
        }
        // A and B: 4 thin + 3 thick; 1: 5 thin + 2 thick; two gaps.
        assert_eq!(dots(BarcodeKind::Codabar, "A1B", 2), 2 * 23 + 20 + 4);
        // `-` and `$` have two thick elements like a digit, `:/.+` three.
        assert_eq!(dots(BarcodeKind::Codabar, "A-$:/.+B", 2), 6 * 23 + 2 * 20 + 7 * 2);
        assert_eq!(dots(BarcodeKind::Code93, "AB", 2), (37 + 18) * 2);
        assert_eq!(dots(BarcodeKind::Code93, "Ab", 2), (37 + 27) * 2);
        // The width is that of the module width actually sent.
        assert_eq!(dots(BarcodeKind::Ean13, "400638133393", 1), 190);
        assert!(barcode_width(BarcodeKind::Ean13, b"1", 2).is_err());
    }

    #[test]
    fn largest_width_that_fits() {
        let largest = |n: usize, paper| {
            largest_barcode_width(BarcodeKind::Code39, "1".repeat(n).as_bytes(), paper).unwrap()
        };
        assert_eq!(largest(10, 576), Some(3));
        assert_eq!(largest(10, 384), Some(2));
        assert_eq!(largest(18, 576), None);
        assert_eq!(largest(1, 576), Some(6));
        let qr = |n: usize, paper| {
            largest_qr_module("a".repeat(n).as_bytes(), QrErrorCorrection::Medium, paper).unwrap()
        };
        // 33 bytes: version 3, 29 modules.
        assert_eq!(qr(33, 384), Some(13));
        assert_eq!(qr(33, 576), Some(16));
        assert_eq!(qr(2331, 576), Some(3));
        assert_eq!(qr(2331, 100), None);
        assert!(largest_qr_module(b"", QrErrorCorrection::Low, 576).is_err());
    }

    #[test]
    fn qr_limits_follow_the_level_and_the_characters() {
        // Largest amounts of digits, capital letters and other bytes at each
        // level (ISO/IEC 18004, version 40).
        for (ec, digits, letters, bytes) in [
            (QrErrorCorrection::Low, 7089, 4296, 2953),
            (QrErrorCorrection::Medium, 5596, 3391, 2331),
            (QrErrorCorrection::Quartile, 3993, 2420, 1663),
            (QrErrorCorrection::High, 3057, 1852, 1273),
        ] {
            for (character, max) in [(b'1', digits), (b'A', letters), (b'a', bytes)] {
                let mut p = EscPos::new();
                p.qr(&vec![character; max], 4, ec).unwrap();
                let mut p = EscPos::new();
                let error = p.qr(&vec![character; max + 1], 4, ec).unwrap_err();
                assert!(
                    matches!(error, EscPosError::TooLong { len, max: m, .. } if len == max + 1 && m == max),
                    "{ec:?} {error}"
                );
                assert!(p.is_empty());
            }
            assert_eq!(usize::from(QR_BYTE_CAPACITY[39][ec.index()]), bytes);
        }
        // Mixed data that fits only when the digits are packed is accepted.
        let mut mixed = vec![b'1'; 3500];
        mixed.extend(b"abc");
        EscPos::new().qr(&mixed, 4, QrErrorCorrection::Low).unwrap();
    }

    #[test]
    fn qr_widths() {
        let dots = |n: usize, module, ec| qr_width(&vec![b'a'; n], module, ec).unwrap().dots();
        assert_eq!(dots(1, 1, QrErrorCorrection::High), 21);
        assert_eq!(dots(14, 4, QrErrorCorrection::Medium), 21 * 4);
        assert_eq!(dots(15, 4, QrErrorCorrection::Medium), 25 * 4);
        assert_eq!(dots(33, 16, QrErrorCorrection::Medium), 464);
        assert_eq!(dots(63, 16, QrErrorCorrection::Medium), 592);
        assert_eq!(dots(2953, 1, QrErrorCorrection::Low), 177);
        // The module size is limited as in the command.
        assert_eq!(dots(1, 0, QrErrorCorrection::Low), 21);
        assert_eq!(dots(1, 200, QrErrorCorrection::Low), 21 * 16);
        // More digits than byte mode holds give the largest code.
        let digits = qr_width(&[b'1'; 7000], 1, QrErrorCorrection::Low).unwrap();
        assert_eq!(digits.dots(), 177);
        assert!(qr_width(&[b'a'; 2954], 1, QrErrorCorrection::Low).is_err());
        assert!(qr_width(b"", 1, QrErrorCorrection::Low).is_err());
        // The sums of the table as computed from the block sizes of the
        // standard, to catch an accidental edit.
        let sum = |ec: usize| QR_BYTE_CAPACITY.iter().map(|row| u32::from(row[ec])).sum::<u32>();
        assert_eq!([sum(0), sum(1), sum(2), sum(3)], [43_949, 34_403, 24_604, 18_900]);
    }

    #[test]
    fn pdf417_exact_bytes() {
        let mut p = EscPos::new();
        p.pdf417(b"abc", &Pdf417::default()).unwrap();
        assert_eq!(
            p.as_bytes(),
            [
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x41, 0, // columns
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x42, 0, // rows
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x43, 3, // module width
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x44, 3, // row height
                0x1D, 0x28, 0x6B, 4, 0, 0x30, 0x45, 0x30, 0x32, // error correction level 2
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x46, 0, // standard
                0x1D, 0x28, 0x6B, 6, 0, 0x30, 0x50, 0x30, b'a', b'b', b'c', // data
                0x1D, 0x28, 0x6B, 3, 0, 0x30, 0x51, 0x30, // print
            ]
        );
        let mut p = EscPos::new();
        let layout = Pdf417 { truncated: true, ec_level: 8, ..Pdf417::default() };
        p.pdf417(&[b'x'; 600], &layout).unwrap();
        let contains = |needle: &[u8]| p.as_bytes().windows(needle.len()).any(|w| w == needle);
        assert!(contains(&[0x30, 0x45, 0x30, 0x38]) && contains(&[0x30, 0x46, 1]));
        assert!(contains(&[0x6B, 0x5B, 0x02, 0x30, 0x50, 0x30])); // 603 = 0x025B
    }

    #[test]
    fn pdf417_refuses_bad_layouts_and_data_that_cannot_fit() {
        let base = Pdf417::default();
        for bad in [
            Pdf417 { columns: 31, ..base },
            Pdf417 { rows: 1, ..base },
            Pdf417 { rows: 2, ..base },
            Pdf417 { rows: 91, ..base },
            Pdf417 { module_width: 1, ..base },
            Pdf417 { module_width: 9, ..base },
            Pdf417 { row_height: 1, ..base },
            Pdf417 { row_height: 9, ..base },
            Pdf417 { ec_level: 9, ..base },
            Pdf417 { columns: 30, rows: 90, ..base },
            // One column and three rows hold less than the correction alone.
            Pdf417 { columns: 1, rows: 3, ..base },
        ] {
            let mut p = EscPos::new();
            assert!(p.pdf417(b"abc", &bad).is_err(), "{bad:?}");
            assert!(p.is_empty());
        }
        let mut p = EscPos::new();
        assert!(p.pdf417(b"", &base).is_err());
        // The standard's limits for a whole code at error correction level 0.
        let low = Pdf417 { ec_level: 0, ..base };
        p.pdf417(&[b'1'; 2710], &low).unwrap();
        p.pdf417(&[b'x'; 1850], &low).unwrap();
        p.pdf417(&[0xFF; 1108], &low).unwrap();
        assert!(p.pdf417(&[b'1'; 2720], &low).is_err());
        assert!(p.pdf417(&[b'x'; 1852], &low).is_err());
        assert!(p.pdf417(&[0xFF; 1112], &low).is_err());
        assert!(p.pdf417(&[b'x'; 900], &Pdf417 { ec_level: 8, ..base }).is_err());
    }

    #[test]
    fn pdf417_width() {
        let base = Pdf417 { columns: 6, module_width: 2, ..Pdf417::default() };
        assert_eq!(base.width().map(SymbolWidth::dots), Some((17 * 6 + 69) * 2));
        let truncated = Pdf417 { truncated: true, ..base };
        assert_eq!(truncated.width().map(SymbolWidth::dots), Some((17 * 6 + 35) * 2));
        assert_eq!(Pdf417::default().width(), None);
    }

    #[test]
    fn barcode_text_exact_bytes() {
        for (position, font, bytes) in [
            (BarcodeTextPosition::None, BarcodeTextFont::A, [0x1D, 0x48, 0, 0x1D, 0x66, 0]),
            (BarcodeTextPosition::Above, BarcodeTextFont::B, [0x1D, 0x48, 1, 0x1D, 0x66, 1]),
            (BarcodeTextPosition::Below, BarcodeTextFont::A, [0x1D, 0x48, 2, 0x1D, 0x66, 0]),
            (BarcodeTextPosition::AboveAndBelow, BarcodeTextFont::B, [0x1D, 0x48, 3, 0x1D, 0x66, 1]),
        ] {
            let mut p = EscPos::new();
            p.barcode_text(BarcodeText { position, font });
            assert_eq!(p.as_bytes(), bytes);
        }
    }

    #[test]
    fn beep_checks_the_documented_range() {
        let mut p = EscPos::new();
        p.beep(1, 9).unwrap().beep(9, 1).unwrap();
        assert_eq!(p.as_bytes(), [0x1B, 0x42, 1, 9, 0x1B, 0x42, 9, 1]);
        let mut p = EscPos::new();
        for (times, duration) in [(0, 1), (10, 1), (1, 0), (1, 10), (1, 50), (3, 120)] {
            assert!(p.beep(times, duration).is_err(), "{times} {duration}");
        }
        assert!(p.is_empty());
    }

    #[test]
    fn drawer_pulse_takes_milliseconds() {
        // The bytes of the queue setting, which open the drawer.
        let mut p = EscPos::new();
        p.drawer_pulse(DrawerPin::Pin2, 50, 510).unwrap();
        assert_eq!(p.as_bytes(), [0x1B, 0x70, 0x00, 0x19, 0xFF]);
        let mut p = EscPos::new();
        p.drawer_pulse(DrawerPin::Pin5, 101, 2).unwrap();
        assert_eq!(p.as_bytes(), [0x1B, 0x70, 0x01, 51, 1]);
        let mut p = EscPos::new();
        assert!(p.drawer_pulse(DrawerPin::Pin2, 0, 100).is_err());
        assert!(p.drawer_pulse(DrawerPin::Pin2, 100, 511).is_err());
        assert!(p.is_empty());
    }

    #[test]
    fn size_has_the_width_in_the_high_half() {
        // Rongta's RP80 command set and ESC/POS agree on this. The two were
        // swapped up to version 0.4.0.
        let mut p = EscPos::new();
        p.size(2, 1).size(1, 2).size(3, 8).size(0, 9);
        assert_eq!(
            p.as_bytes(),
            [GS, b'!', 0x10, GS, b'!', 0x01, GS, b'!', 0x27, GS, b'!', 0x07]
        );
        let kinds: Vec<_> = crate::decode::decode(p.as_bytes()).map(|c| c.kind).collect();
        assert_eq!(kinds[0], crate::decode::Kind::Size { width: 2, height: 1 });
    }

    #[test]
    fn text_encoded_keeps_ascii_and_reports_unknown_characters() {
        let mut p = EscPos::new();
        p.text_encoded("Total 5\n").unwrap();
        assert_eq!(p.as_bytes(), b"Total 5\n");
        for (text, code) in [("\u{e9} \u{4e2d}", "U+4E2D"), ("a\x1B@", "U+001B")] {
            let error = p.text_encoded(text).unwrap_err();
            assert_eq!(p.as_bytes(), b"Total 5\n");
            assert!(error.to_string().contains(code), "{error}");
        }
        p.text_encoded("\u{e9}").unwrap();
        assert!(p.as_bytes().ends_with(&[FS, b'.', ESC, b't', 0, 0x82]));
    }
}
