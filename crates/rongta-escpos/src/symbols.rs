//! Draw the barcodes of `GS k` as bars, to preview them and to find out
//! whether they fit on the paper.
//!
//! The printer builds its barcodes itself. What is computed here follows the
//! published symbologies and Rongta's `GS w` table (in the command set for
//! the RP325 to RP328) for the element widths, so sizes should agree with
//! paper; that has not been measured on an RP332.

use std::fmt;

use crate::BarcodeKind;

/// A barcode or QR code that cannot be built from the given data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SymbolError {
    pub reason: &'static str,
}

impl fmt::Display for SymbolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.reason)
    }
}

impl std::error::Error for SymbolError {}

fn error<T>(reason: &'static str) -> Result<T, SymbolError> {
    Err(SymbolError { reason })
}

/// The bars of one barcode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Barcode {
    elements: Vec<u8>,
    text: String,
    data: Vec<u8>,
}

impl Barcode {
    /// Bars whose readable text is also what `GS k` takes.
    fn new(elements: Vec<u8>, text: String) -> Self {
        let data = text.clone().into_bytes();
        Barcode {
            elements,
            text,
            data,
        }
    }

    /// Build the barcode a printer makes of the data of `GS k`.
    ///
    /// `symbology` counts from 0 (UPC-A) to 8 (CODE128), as in
    /// [`crate::decode::Kind::Barcode`]. `module` is `n` of `GS w`, 2 to 6.
    pub fn from_command(symbology: u8, data: &[u8], module: u8) -> Result<Self, SymbolError> {
        let m = module.clamp(1, 6);
        match symbology {
            0 => ean13(&upc_a_digits(data)?, true, m),
            1 => upc_e(data, m),
            2 => ean13(&with_check_digit::<13>(data)?, false, m),
            3 => ean8(&with_check_digit::<8>(data)?, m),
            4 => code39(data, m),
            5 => itf(data, m),
            6 => codabar(data, m),
            7 => code93(data, m),
            8 => code128(data, m),
            _ => error("this barcode type is not drawn"),
        }
    }

    /// Widths in dots, alternately a bar and a gap, beginning and ending with
    /// a bar.
    pub fn elements(&self) -> &[u8] {
        &self.elements
    }

    /// Width of the whole symbol in dots, without the blank margins a
    /// scanner needs (about ten modules on both sides).
    pub fn width_dots(&self) -> u32 {
        self.elements.iter().map(|w| u32::from(*w)).sum()
    }

    /// The readable text a printer sets above or below the bars.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The same content for `GS k`, in the form Rongta's command set asks
    /// for: numbers with their check digit, UPC-E as the UPC-A number of 12
    /// digits it stands for, CODABAR in capitals and CODE39 without the `*`
    /// around it. [`Barcode::from_command`] also reads the other forms, which
    /// some printers take.
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

/// Number of `kind` in `GS k`, counted from 0.
pub fn symbology(kind: BarcodeKind) -> u8 {
    match kind {
        BarcodeKind::UpcA => 0,
        BarcodeKind::UpcE => 1,
        BarcodeKind::Ean13 => 2,
        BarcodeKind::Ean8 => 3,
        BarcodeKind::Code39 => 4,
        BarcodeKind::Itf => 5,
        BarcodeKind::Codabar => 6,
        BarcodeKind::Code93 => 7,
        BarcodeKind::Code128 => 8,
    }
}

// ---------------------------------------------------------------------------
// UPC and EAN
// ---------------------------------------------------------------------------

/// Element widths of the digits 0 to 9.
const EAN_DIGITS: [[u8; 4]; 10] = [
    [3, 2, 1, 1],
    [2, 2, 2, 1],
    [2, 1, 2, 2],
    [1, 4, 1, 1],
    [1, 1, 3, 2],
    [1, 2, 3, 1],
    [1, 1, 1, 4],
    [1, 3, 1, 2],
    [1, 2, 1, 3],
    [3, 1, 1, 2],
];

/// For each first digit of an EAN-13, the left-hand digits that are mirrored
/// (bit 5 is the first of the six).
const EAN13_MIRRORED: [u8; 10] = [
    0b000000, 0b001011, 0b001101, 0b001110, 0b010011, 0b011001, 0b011100, 0b010101, 0b010110,
    0b011010,
];

/// The same for UPC-E, by check digit.
const UPC_E_MIRRORED: [u8; 10] = [
    0b111000, 0b110100, 0b110010, 0b110001, 0b101100, 0b100110, 0b100011, 0b101010, 0b101001,
    0b100101,
];

fn digits(data: &[u8]) -> Result<Vec<u8>, SymbolError> {
    data.iter()
        .map(|b| match b {
            b'0'..=b'9' => Ok(b - b'0'),
            _ => error("only digits are allowed"),
        })
        .collect()
}

/// Check digit of the UPC and EAN codes: weights 3 and 1 from the right.
fn check_digit(digits: &[u8]) -> u8 {
    let sum: u32 = digits
        .iter()
        .rev()
        .zip([3, 1].into_iter().cycle())
        .map(|(d, weight)| u32::from(*d) * weight)
        .sum();
    ((10 - sum % 10) % 10) as u8
}

/// `N` digits, the last one computed if it is not given.
fn with_check_digit<const N: usize>(data: &[u8]) -> Result<[u8; N], SymbolError> {
    let mut d = digits(data)?;
    if d.len() == N - 1 {
        d.push(check_digit(&d));
    }
    let d: [u8; N] = d.try_into().map_err(|_| SymbolError {
        reason: "wrong number of digits",
    })?;
    if d[N - 1] != check_digit(&d[..N - 1]) {
        return error("the last digit is not the correct check digit");
    }
    Ok(d)
}

/// UPC-A is an EAN-13 that starts with 0.
fn upc_a_digits(data: &[u8]) -> Result<[u8; 13], SymbolError> {
    let mut out = [0; 13];
    out[1..].copy_from_slice(&with_check_digit::<12>(data)?);
    Ok(out)
}

fn digit_text(digits: &[u8]) -> String {
    digits.iter().map(|d| char::from(b'0' + d)).collect()
}

/// Append digits, mirrored where the bit is set (the first digit is the
/// highest of `mirrored`).
fn push_ean(out: &mut Vec<u8>, digits: &[u8], mirrored: u8) {
    for (i, d) in digits.iter().enumerate() {
        let widths = EAN_DIGITS[usize::from(*d)];
        if mirrored >> (digits.len() - 1 - i) & 1 != 0 {
            out.extend(widths.iter().rev());
        } else {
            out.extend(widths);
        }
    }
}

/// Multiply modules to dots.
fn scaled(mut elements: Vec<u8>, module: u8, text: String) -> Result<Barcode, SymbolError> {
    for e in &mut elements {
        *e *= module;
    }
    Ok(Barcode::new(elements, text))
}

fn ean13(d: &[u8; 13], upc: bool, module: u8) -> Result<Barcode, SymbolError> {
    let mut out = vec![1, 1, 1];
    push_ean(&mut out, &d[1..7], EAN13_MIRRORED[usize::from(d[0])]);
    out.extend([1; 5]);
    push_ean(&mut out, &d[7..], 0);
    out.extend([1; 3]);
    scaled(out, module, digit_text(&d[usize::from(upc)..]))
}

fn ean8(d: &[u8; 8], module: u8) -> Result<Barcode, SymbolError> {
    let mut out = vec![1, 1, 1];
    push_ean(&mut out, &d[..4], 0);
    out.extend([1; 5]);
    push_ean(&mut out, &d[4..], 0);
    out.extend([1; 3]);
    scaled(out, module, digit_text(d))
}

/// UPC-E: 6 digits, 7 or 8 with the leading 0 and check digit, or a UPC-A
/// number of 11 or 12 digits that has a short form.
fn upc_e(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    let d = digits(data)?;
    let short: [u8; 6] = match d.len() {
        6 => d[..].try_into().expect("length checked"),
        7 | 8 if d[0] == 0 => d[1..7].try_into().expect("length checked"),
        11 | 12 if d[0] == 0 => upc_e_short(d[1..11].try_into().expect("length checked"))?,
        _ => return error("UPC-E needs 6 digits or a number that starts with 0"),
    };
    let check = check_digit(&upc_e_long(short));
    if matches!(d.len(), 8 | 12) && d.last() != Some(&check) {
        return error("the last digit is not the correct check digit");
    }
    let mut out = vec![1, 1, 1];
    push_ean(&mut out, &short, UPC_E_MIRRORED[usize::from(check)]);
    out.extend([1; 6]);
    let mut text = vec![0];
    text.extend(short);
    text.push(check);
    let mut code = scaled(out, module, digit_text(&text))?;
    code.data = digit_text(&upc_e_long(short)).into_bytes();
    code.data.push(b'0' + check);
    Ok(code)
}

/// The UPC-A number behind six UPC-E digits, without its check digit.
fn upc_e_long([a, b, c, d, e, f]: [u8; 6]) -> [u8; 11] {
    match f {
        0..=2 => [0, a, b, f, 0, 0, 0, 0, c, d, e],
        3 => [0, a, b, c, 0, 0, 0, 0, 0, d, e],
        4 => [0, a, b, c, d, 0, 0, 0, 0, 0, e],
        _ => [0, a, b, c, d, e, 0, 0, 0, 0, f],
    }
}

/// The reverse, from the ten digits after the leading 0.
fn upc_e_short(long: [u8; 10]) -> Result<[u8; 6], SymbolError> {
    let [a, b, c, d, e, _, _, h, i, j] = long;
    [
        [a, b, h, i, j, c],
        [a, b, c, i, j, 3],
        [a, b, c, d, j, 4],
        [a, b, c, d, e, j],
    ]
    .into_iter()
    .find(|short| upc_e_long(*short)[1..] == long)
    .ok_or(SymbolError {
        reason: "this number has no UPC-E form",
    })
}

// ---------------------------------------------------------------------------
// Codes with narrow and wide elements
// ---------------------------------------------------------------------------

/// Dots of a narrow and a wide element for `n` of `GS w`, from Rongta's
/// table. 1 is not in the table; it is scaled down from the others.
fn narrow_and_wide(module: u8) -> (u8, u8) {
    match module {
        0 | 1 => (1, 3),
        2 => (2, 5),
        3 => (3, 8),
        4 => (4, 10),
        5 => (5, 13),
        _ => (6, 16),
    }
}

/// Append a pattern of `n` (narrow) and `w` (wide).
fn push_pattern(out: &mut Vec<u8>, pattern: &str, module: u8) {
    let (narrow, wide) = narrow_and_wide(module);
    out.extend(
        pattern
            .bytes()
            .map(|b| if b == b'w' { wide } else { narrow }),
    );
}

/// CODE39: nine elements per character, three of them wide.
const CODE39: [(u8, &str); 44] = [
    (b'0', "nnnwwnwnn"),
    (b'1', "wnnwnnnnw"),
    (b'2', "nnwwnnnnw"),
    (b'3', "wnwwnnnnn"),
    (b'4', "nnnwwnnnw"),
    (b'5', "wnnwwnnnn"),
    (b'6', "nnwwwnnnn"),
    (b'7', "nnnwnnwnw"),
    (b'8', "wnnwnnwnn"),
    (b'9', "nnwwnnwnn"),
    (b'A', "wnnnnwnnw"),
    (b'B', "nnwnnwnnw"),
    (b'C', "wnwnnwnnn"),
    (b'D', "nnnnwwnnw"),
    (b'E', "wnnnwwnnn"),
    (b'F', "nnwnwwnnn"),
    (b'G', "nnnnnwwnw"),
    (b'H', "wnnnnwwnn"),
    (b'I', "nnwnnwwnn"),
    (b'J', "nnnnwwwnn"),
    (b'K', "wnnnnnnww"),
    (b'L', "nnwnnnnww"),
    (b'M', "wnwnnnnwn"),
    (b'N', "nnnnwnnww"),
    (b'O', "wnnnwnnwn"),
    (b'P', "nnwnwnnwn"),
    (b'Q', "nnnnnnwww"),
    (b'R', "wnnnnnwwn"),
    (b'S', "nnwnnnwwn"),
    (b'T', "nnnnwnwwn"),
    (b'U', "wwnnnnnnw"),
    (b'V', "nwwnnnnnw"),
    (b'W', "wwwnnnnnn"),
    (b'X', "nwnnwnnnw"),
    (b'Y', "wwnnwnnnn"),
    (b'Z', "nwwnwnnnn"),
    (b'-', "nwnnnnwnw"),
    (b'.', "wwnnnnwnn"),
    (b' ', "nwwnnnwnn"),
    (b'*', "nwnnwnwnn"),
    (b'$', "nwnwnwnnn"),
    (b'/', "nwnwnnnwn"),
    (b'+', "nwnnnwnwn"),
    (b'%', "nnnwnwnwn"),
];

/// CODABAR: seven elements per character.
const CODABAR: [(u8, &str); 20] = [
    (b'0', "nnnnnww"),
    (b'1', "nnnnwwn"),
    (b'2', "nnnwnnw"),
    (b'3', "wwnnnnn"),
    (b'4', "nnwnnwn"),
    (b'5', "wnnnnwn"),
    (b'6', "nwnnnnw"),
    (b'7', "nwnnwnn"),
    (b'8', "nwwnnnn"),
    (b'9', "wnnwnnn"),
    (b'-', "nnnwwnn"),
    (b'$', "nnwwnnn"),
    (b':', "wnnnwnw"),
    (b'/', "wnwnnnw"),
    (b'.', "wnwnwnn"),
    (b'+', "nnwnwnw"),
    (b'A', "nnwwnwn"),
    (b'B', "nwnwnnw"),
    (b'C', "nnnwnww"),
    (b'D', "nnnwwwn"),
];

/// ITF: five elements per digit.
const ITF: [&str; 10] = [
    "nnwwn", "wnnnw", "nwnnw", "wwnnn", "nnwnw", "wnwnn", "nwwnn", "nnnww", "wnnwn", "nwnwn",
];

/// Characters with a narrow gap between them.
fn push_characters(
    out: &mut Vec<u8>,
    data: impl Iterator<Item = u8>,
    table: &[(u8, &str)],
    module: u8,
) -> Result<(), SymbolError> {
    for b in data {
        let Some((_, pattern)) = table.iter().find(|(c, _)| *c == b) else {
            return error("a character does not exist in this barcode type");
        };
        if !out.is_empty() {
            push_pattern(out, "n", module);
        }
        push_pattern(out, pattern, module);
    }
    Ok(())
}

fn ascii_text(data: &[u8]) -> String {
    data.iter()
        .map(|b| match b {
            b' '..=b'~' => char::from(*b),
            _ => ' ',
        })
        .collect()
}

fn code39(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    // `*` starts and ends every code; some programs send it themselves.
    let inner = data
        .strip_prefix(b"*")
        .and_then(|d| d.strip_suffix(b"*"))
        .unwrap_or(data);
    if inner.is_empty() || inner.contains(&b'*') {
        return error("no data, or * inside the data");
    }
    let mut elements = Vec::with_capacity((inner.len() + 2) * 10);
    let framed = [b"*", inner, b"*"].concat();
    push_characters(&mut elements, framed.into_iter(), &CODE39, module)?;
    Ok(Barcode::new(elements, ascii_text(inner)))
}

fn codabar(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    let upper = data.to_ascii_uppercase();
    match &upper[..] {
        [b'A'..=b'D', inner @ .., b'A'..=b'D'] if !inner.iter().any(u8::is_ascii_alphabetic) => {}
        _ => return error("CODABAR data starts and ends with A, B, C or D"),
    }
    let mut elements = Vec::with_capacity(upper.len() * 8);
    push_characters(&mut elements, upper.iter().copied(), &CODABAR, module)?;
    Ok(Barcode::new(elements, ascii_text(&upper)))
}

fn itf(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    let d = digits(data)?;
    if d.is_empty() || !d.len().is_multiple_of(2) {
        return error("ITF needs an even number of digits");
    }
    let mut elements = Vec::with_capacity(d.len() * 5 + 7);
    push_pattern(&mut elements, "nnnn", module);
    for pair in d.as_chunks::<2>().0 {
        // The first digit is in the bars, the second in the gaps.
        let [bars, gaps] = [ITF[usize::from(pair[0])], ITF[usize::from(pair[1])]];
        let both: String = bars
            .chars()
            .zip(gaps.chars())
            .flat_map(|(a, b)| [a, b])
            .collect();
        push_pattern(&mut elements, &both, module);
    }
    push_pattern(&mut elements, "wnn", module);
    Ok(Barcode::new(elements, digit_text(&d)))
}

// ---------------------------------------------------------------------------
// CODE93
// ---------------------------------------------------------------------------

/// Nine modules per character, a bar where the bit is set. The order is the
/// value of the characters: 0-9, A-Z, `-. $/+%`, the four shift characters
/// and the start character.
const CODE93: [u16; 48] = [
    0x114, 0x148, 0x144, 0x142, 0x128, 0x124, 0x122, 0x150, 0x112, 0x10A, 0x1A8, 0x1A4, 0x1A2,
    0x194, 0x192, 0x18A, 0x168, 0x164, 0x162, 0x134, 0x11A, 0x158, 0x14C, 0x146, 0x12C, 0x116,
    0x1B4, 0x1B2, 0x1AC, 0x1A6, 0x196, 0x19A, 0x16C, 0x166, 0x136, 0x13A, 0x12E, 0x1D4, 0x1D2,
    0x1CA, 0x16E, 0x176, 0x1AE, 0x126, 0x1DA, 0x1D6, 0x132, 0x15E,
];
const CODE93_CHARACTERS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ-. $/+%";
/// Values of the shift characters `($)`, `(%)`, `(/)` and `(+)`.
const SHIFT_DOLLAR: u8 = 43;
const SHIFT_PERCENT: u8 = 44;
const SHIFT_SLASH: u8 = 45;
const SHIFT_PLUS: u8 = 46;
const CODE93_START: u8 = 47;

/// A character as one or two CODE93 values.
fn code93_values(b: u8, out: &mut Vec<u8>) {
    if let Some(value) = CODE93_CHARACTERS.iter().position(|c| *c == b) {
        out.push(value as u8);
        return;
    }
    let (shift, letter) = match b {
        0 => (SHIFT_PERCENT, b'U'),
        0x01..=0x1A => (SHIFT_DOLLAR, b'A' + b - 0x01),
        0x1B..=0x1F => (SHIFT_PERCENT, b'A' + b - 0x1B),
        b'!'..=b',' => (SHIFT_SLASH, b'A' + b - b'!'),
        b':' => (SHIFT_SLASH, b'Z'),
        b';'..=b'?' => (SHIFT_PERCENT, b'F' + b - b';'),
        b'@' => (SHIFT_PERCENT, b'V'),
        b'['..=b'_' => (SHIFT_PERCENT, b'K' + b - b'['),
        b'`' => (SHIFT_PERCENT, b'W'),
        b'a'..=b'z' => (SHIFT_PLUS, b'A' + b - b'a'),
        b'{'..=b'~' => (SHIFT_PERCENT, b'P' + b - b'{'),
        _ => (SHIFT_PERCENT, b'T'),
    };
    out.extend([shift, 10 + letter - b'A']);
}

fn code93(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    if data.is_empty() || !data.is_ascii() {
        return error("CODE93 needs ASCII data");
    }
    let mut values = Vec::with_capacity(data.len() * 2 + 4);
    for b in data {
        code93_values(*b, &mut values);
    }
    // Two check characters with weights that count up from the right and
    // start again after 20 and 15.
    for limit in [20, 15] {
        let sum: usize = values
            .iter()
            .rev()
            .zip((1..=limit).cycle())
            .map(|(v, weight)| usize::from(*v) * weight)
            .sum();
        values.push((sum % 47) as u8);
    }
    let mut elements = Vec::with_capacity((values.len() + 2) * 6 + 1);
    let framed = [CODE93_START]
        .into_iter()
        .chain(values)
        .chain([CODE93_START]);
    for value in framed {
        push_bits(&mut elements, CODE93[usize::from(value)]);
    }
    elements.push(1);
    let mut code = scaled(elements, module, ascii_text(data))?;
    code.data = data.to_vec();
    Ok(code)
}

/// Append the runs of equal bits in a nine-module pattern. Every pattern
/// starts with a bar and ends with a gap.
fn push_bits(out: &mut Vec<u8>, bits: u16) {
    let mut last = 1;
    let mut run = 0;
    for i in (0..9).rev() {
        let bit = bits >> i & 1;
        if bit != last {
            out.push(run);
            run = 0;
            last = bit;
        }
        run += 1;
    }
    out.push(run);
}

// ---------------------------------------------------------------------------
// CODE128
// ---------------------------------------------------------------------------

/// Element widths of the values 0 to 105, six digits each.
const CODE128: [u32; 106] = [
    212222, 222122, 222221, 121223, 121322, 131222, 122213, 122312, 132212, 221213, 221312, 231212,
    112232, 122132, 122231, 113222, 123122, 123221, 223211, 221132, 221231, 213212, 223112, 312131,
    311222, 321122, 321221, 312212, 322112, 322211, 212123, 212321, 232121, 111323, 131123, 131321,
    112313, 132113, 132311, 211313, 231113, 231311, 112133, 112331, 132131, 113123, 113321, 133121,
    313121, 211331, 231131, 213113, 213311, 213131, 311123, 311321, 331121, 312113, 312311, 332111,
    314111, 221411, 431111, 111224, 111422, 121124, 121421, 141122, 141221, 112214, 112412, 122114,
    122411, 142112, 142211, 241211, 221114, 413111, 241112, 134111, 111242, 121142, 121241, 114212,
    124112, 124211, 411212, 421112, 421211, 212141, 214121, 412121, 111143, 111341, 131141, 114113,
    114311, 411113, 411311, 113141, 114131, 311141, 411131, 211412, 211214, 211232,
];
const CODE128_STOP: [u8; 7] = [2, 3, 3, 1, 1, 1, 2];

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodeSet {
    A,
    B,
    C,
}

/// CODE128 with the escapes of ESC/POS: `{A`, `{B`, `{C` select a code set,
/// `{S` shifts one character, `{1` to `{4` are the function characters and
/// `{{` is a brace. In code set C every byte is a number from 0 to 99.
fn code128(data: &[u8], module: u8) -> Result<Barcode, SymbolError> {
    let (mut set, start, mut rest) = match data {
        [b'{', b'A', rest @ ..] => (CodeSet::A, 103, rest),
        [b'{', b'B', rest @ ..] => (CodeSet::B, 104, rest),
        [b'{', b'C', rest @ ..] => (CodeSet::C, 105, rest),
        _ => return error("CODE128 data must start with {A, {B or {C"),
    };
    let mut values = vec![start];
    let mut text = String::new();
    let mut shifted = false;
    while let [first, more @ ..] = rest {
        rest = more;
        // In code set C a last { is the number 123, which does not exist.
        if *first == b'{' && (set != CodeSet::C || !more.is_empty()) {
            let [code, after @ ..] = more else {
                return error("CODE128 data ends with {");
            };
            let value = match (code, set) {
                (b'A', CodeSet::B | CodeSet::C) => {
                    set = CodeSet::A;
                    Some(101)
                }
                (b'B', CodeSet::A | CodeSet::C) => {
                    set = CodeSet::B;
                    Some(100)
                }
                (b'C', CodeSet::A | CodeSet::B) => {
                    set = CodeSet::C;
                    Some(99)
                }
                (b'S', CodeSet::A | CodeSet::B) => {
                    shifted = true;
                    Some(98)
                }
                (b'1', _) => Some(102),
                (b'2', CodeSet::A | CodeSet::B) => Some(97),
                (b'3', CodeSet::A | CodeSet::B) => Some(96),
                (b'4', CodeSet::A) => Some(101),
                (b'4', CodeSet::B) => Some(100),
                (b'{', CodeSet::B) => None,
                _ => return error("unknown { sequence in CODE128 data"),
            };
            rest = after;
            if let Some(value) = value {
                values.push(value);
                continue;
            }
        }
        let current = match (set, shifted) {
            (CodeSet::A, true) => CodeSet::B,
            (CodeSet::B, true) => CodeSet::A,
            (set, _) => set,
        };
        shifted = false;
        let b = *first;
        values.push(match (current, b) {
            (CodeSet::C, 0..=99) => {
                text.push_str(&format!("{b:02}"));
                b
            }
            (CodeSet::A, 0..=0x1F) => b + 64,
            (CodeSet::A, b' '..=b'_') | (CodeSet::B, b' '..=0x7F) => {
                text.push_str(&ascii_text(&[b]));
                b - b' '
            }
            _ => return error("a byte does not exist in the selected CODE128 code set"),
        });
    }
    if values.len() == 1 {
        return error("CODE128 data is empty");
    }
    let sum: usize = values
        .iter()
        .enumerate()
        .map(|(i, v)| i.max(1) * usize::from(*v))
        .sum();
    values.push((sum % 103) as u8);
    let mut elements = Vec::with_capacity(values.len() * 6 + 7);
    for value in values {
        let mut widths = CODE128[usize::from(value)];
        let mut six = [0; 6];
        for w in six.iter_mut().rev() {
            *w = (widths % 10) as u8;
            widths /= 10;
        }
        elements.extend(six);
    }
    elements.extend(CODE128_STOP);
    let mut code = scaled(elements, module, text)?;
    code.data = data.to_vec();
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode::{decode, Kind};
    use crate::fuzz::Rng;
    use crate::EscPos;

    fn build(symbology: u8, data: &[u8]) -> Barcode {
        Barcode::from_command(symbology, data, 2).unwrap()
    }

    /// Modules as a string of 1 (bar) and 0, for codes with one module size.
    fn modules(b: &Barcode, module: u8) -> String {
        b.elements()
            .iter()
            .enumerate()
            .map(|(i, w)| ["1", "0"][i % 2].repeat(usize::from(w / module)))
            .collect()
    }

    #[test]
    fn ean13_and_upc_a() {
        let b = build(2, b"400638133393");
        assert_eq!(b.text(), "4006381333931");
        assert_eq!(b.width_dots(), 95 * 2);
        // This pattern was read back with ZXing, as were codes of every type.
        assert_eq!(
            modules(&build(2, b"4003994155486"), 2),
            "101\
             000110101001110111101000101100101110011101\
             01010\
             110011010011101001110101110010010001010000\
             101"
        );
        let b = build(0, b"03600029145");
        assert_eq!((b.text(), b.width_dots()), ("036000291452", 95 * 2));
        assert_eq!(b.elements(), build(2, b"0036000291452").elements());
        assert!(Barcode::from_command(2, b"4006381333930", 2).is_err());
        assert!(Barcode::from_command(2, b"400638133", 2).is_err());
    }

    #[test]
    fn ean8_and_upc_e() {
        let b = build(3, b"7351353");
        assert_eq!((b.text(), b.width_dots()), ("73513537", 67 * 2));
        let b = build(1, b"425261");
        assert_eq!((b.text(), b.width_dots()), ("04252614", 51 * 2));
        for same in [
            &b"0425261"[..],
            b"04252614",
            b"04210000526",
            b"042100005264",
        ] {
            assert_eq!(build(1, same), b);
        }
        assert!(Barcode::from_command(1, b"01234567890", 2).is_err());
        assert!(Barcode::from_command(1, b"04252613", 2).is_err());
    }

    #[test]
    fn short_and_long_upc_e_agree() {
        for n in 0..1_000_000u32 {
            let short: [u8; 6] = std::array::from_fn(|i| (n / 10u32.pow(5 - i as u32) % 10) as u8);
            let long = upc_e_long(short);
            let back = upc_e_short(long[1..].try_into().unwrap()).unwrap();
            // Two short forms can mean one number; the number must agree.
            assert_eq!(upc_e_long(back), long);
        }
    }

    #[test]
    fn data_has_the_form_of_rongtas_command_set() {
        for (symbology, given, want) in [
            (0, &b"03600029145"[..], &b"036000291452"[..]),
            // GS k 66 takes 11 or 12 digits and prints fewer as text.
            (1, b"425261", b"042100005264"),
            (1, b"04252614", b"042100005264"),
            (1, b"04210000526", b"042100005264"),
            (3, b"7351353", b"73513537"),
            (4, b"*AB*", b"AB"),
            (5, b"1234", b"1234"),
            (6, b"a12b", b"A12B"),
            (7, b"a\x01", b"a\x01"),
            (8, b"{C\x0C{Bx", b"{C\x0C{Bx"),
        ] {
            let code = build(symbology, given);
            assert_eq!(code.data(), want);
            assert_eq!(build(symbology, want), code);
        }
    }

    #[test]
    fn widths_follow_rongtas_table() {
        // 18 characters of CODE39 at n = 2 take 578 dots.
        assert_eq!(build(4, &[b'A'; 18]).width_dots(), 578);
        // CODE128 has 35 + 11 n modules.
        let data = [&b"{B"[..], &[b'x'; 24]].concat();
        assert_eq!(build(8, &data).width_dots(), (35 + 11 * 24) * 2);
        assert_eq!(build(4, b"*AB*"), build(4, b"AB"));
    }

    #[test]
    fn code128_code_sets() {
        // The example of Rongta's command set: No. 123456.
        let b = build(8, b"{BNo.{C\x0C\x22\x38");
        assert_eq!(b.text(), "No.123456");
        assert_eq!(b.width_dots(), (35 + 11 * 7) * 2);
        // ASCII digits after {C are numbers as well, just not the wanted ones.
        assert_eq!(build(8, b"{C12").text(), "4950");
        // Number 123 in set C is no value, but { is an escape there.
        for bad in [
            &b"123"[..],
            b"{B",
            b"{Aabc",
            b"{B\x01",
            b"{Bab{x",
            b"{Bab{",
            b"{C\x64",
            b"{C{",
        ] {
            assert!(Barcode::from_command(8, bad, 2).is_err(), "{bad:?}");
        }
        assert_eq!(build(8, b"{B{{a").text(), "{a");
        assert_eq!(build(8, b"{BA{S\x01B").text(), "AB");
    }

    #[test]
    fn code128_patterns_are_distinct_and_eleven_modules_wide() {
        let mut seen = std::collections::HashSet::new();
        for p in CODE128 {
            let sum: u32 = p.to_string().chars().filter_map(|c| c.to_digit(10)).sum();
            assert_eq!(sum, 11, "{p}");
            assert!(seen.insert(p), "{p}");
        }
        let distinct: std::collections::HashSet<_> = CODE93.iter().collect();
        assert_eq!(distinct.len(), CODE93.len());
    }

    #[test]
    fn every_accepted_builder_barcode_with_a_check_digit_can_be_drawn() {
        for (kind, data) in [
            (BarcodeKind::UpcA, &b"03600029145"[..]),
            (BarcodeKind::UpcE, b"04210000526"),
            (BarcodeKind::Ean13, b"400638133393"),
            (BarcodeKind::Ean8, b"7351353"),
            (BarcodeKind::Code39, b"ABC-123"),
            (BarcodeKind::Itf, b"123456"),
            (BarcodeKind::Codabar, b"A123456B"),
            (BarcodeKind::Code93, b"Abc 1"),
            (BarcodeKind::Code128, b"Order {12}"),
        ] {
            let mut p = EscPos::new();
            p.barcode(kind, data, 80, 2).unwrap();
            let last = decode(p.as_bytes()).last().unwrap();
            let Kind::Barcode {
                symbology: number,
                data,
            } = last.kind
            else {
                panic!("{last:?}");
            };
            assert_eq!(number, symbology(kind));
            let b = Barcode::from_command(number, data, 2).unwrap();
            assert!(b.elements().len() % 2 == 1 && !b.elements().contains(&0));
            assert!(!b.text().is_empty());
        }
    }

    #[test]
    fn random_data_never_panics() {
        let mut rng = Rng::new(0x5EED_0003);
        for _ in 0..60_000 {
            let mut data: Vec<u8> = (0..rng.below(20)).map(|_| rng.byte()).collect();
            if rng.below(2) == 0 {
                data.iter_mut().for_each(|b| *b = b'0' + *b % 10);
            }
            if rng.below(2) == 0 {
                data.splice(..0, [b'{', b'A' + rng.below(3) as u8]);
            }
            let symbology = rng.below(12) as u8;
            if let Ok(b) = Barcode::from_command(symbology, &data, rng.byte()) {
                assert!(b.elements().len() % 2 == 1 && !b.elements().contains(&0));
            }
        }
    }
}
