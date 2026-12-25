//! ESC/POS command construction.

use std::fmt;

use crate::{ESC, FS, GS};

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
/// code sets B and C, for [`EscPos::barcode`].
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
pub const QR_MAX_DATA: usize = 7089;
/// Largest `GS v 0` width in bytes (1024 dots).
pub const RASTER_MAX_WIDTH_BYTES: u16 = 128;
/// Largest `GS v 0` height in rows accepted by the specification.
pub const RASTER_MAX_ROWS: u16 = 4095;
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

    /// Print text as raw bytes (encoding is the caller's responsibility).
    pub fn text(&mut self, text: &str) -> &mut Self {
        self.buf.extend_from_slice(text.as_bytes());
        self
    }

    /// Print text followed by a line feed.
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

    /// `GS ! n` - character size, width/height multipliers 1..=8.
    pub fn size(&mut self, width: u8, height: u8) -> &mut Self {
        let w = width.clamp(1, 8) - 1;
        let h = height.clamp(1, 8) - 1;
        self.buf.extend_from_slice(&[GS, b'!', (h << 4) | w]);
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

    /// `ESC p m t1 t2` - kick the cash drawer.
    pub fn kick_drawer(&mut self, pin: u8, on_ms: u8, off_ms: u8) -> &mut Self {
        let m = if pin == 5 { 1 } else { 0 };
        self.buf.extend_from_slice(&[ESC, b'p', m, on_ms, off_ms]);
        self
    }

    /// `ESC B n t` - buzzer (Rongta extension: `ESC B n t`).
    pub fn buzzer(&mut self, times: u8, duration: u8) -> &mut Self {
        self.buf.extend_from_slice(&[ESC, b'B', times, duration]);
        self
    }

    /// `GS k m n d1..dn` - print a barcode (function B, length-prefixed).
    ///
    /// The data is validated for the symbology first; on error nothing is
    /// appended. `height` is in dots (minimum 1), `width` the module width.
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
        self.buf.extend_from_slice(&[GS, b'w', width.clamp(1, 6)]);
        self.buf
            .extend_from_slice(&[GS, b'k', kind.function_b_id(), len]);
        self.buf.extend_from_slice(&encoded);
        Ok(self)
    }

    /// `GS ( k` - print a QR code (model 2).
    ///
    /// `data` must hold 1..=[`QR_MAX_DATA`] bytes; on error nothing is
    /// appended.
    pub fn qr(
        &mut self,
        data: &[u8],
        module_size: u8,
        ec: QrErrorCorrection,
    ) -> Result<&mut Self, EscPosError> {
        if data.is_empty() {
            return Err(EscPosError::Empty { what: "QR data" });
        }
        if data.len() > QR_MAX_DATA {
            return Err(EscPosError::TooLong {
                what: "QR data",
                len: data.len(),
                max: QR_MAX_DATA,
            });
        }
        // Cannot fail: QR_MAX_DATA + 3 fits in u16.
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
            .extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 67, module_size.clamp(1, 16)]);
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

    /// Query status with `GS r n` (1 = status, 2 = offline cause, 4 = paper).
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

        p.qr(&vec![b'a'; QR_MAX_DATA], 4, QrErrorCorrection::Low)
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
        assert!(p.raster(1, RASTER_MAX_ROWS + 1, &vec![0; 4096]).is_err());
        assert!(p.is_empty());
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
        // height 0 is raised to 1, width clamped to 6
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
        // Digit pairs count once: 500 digits still fit the length byte.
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
}
