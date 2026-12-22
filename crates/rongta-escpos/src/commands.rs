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
    /// CODE128. Data may start with a `{A`, `{B` or `{C` code-set selector;
    /// without one, code set B is selected and literal `{` are escaped.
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

    /// Normalise and validate barcode data for this symbology.
    fn encode_data(self, data: &[u8]) -> Result<Vec<u8>, EscPosError> {
        let invalid = |reason: &'static str| EscPosError::InvalidBarcode { kind: self, reason };
        let all_digits = data.iter().all(u8::is_ascii_digit);
        let encoded = match self {
            BarcodeKind::UpcA => {
                if !(all_digits && matches!(data.len(), 11 | 12)) {
                    return Err(invalid("UPC-A needs 11 or 12 digits"));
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
                data.to_vec()
            }
            BarcodeKind::Ean13 => {
                if !(all_digits && matches!(data.len(), 12 | 13)) {
                    return Err(invalid("EAN-13 needs 12 or 13 digits"));
                }
                data.to_vec()
            }
            BarcodeKind::Ean8 => {
                if !(all_digits && matches!(data.len(), 7 | 8)) {
                    return Err(invalid("EAN-8 needs 7 or 8 digits"));
                }
                data.to_vec()
            }
            BarcodeKind::Code39 => {
                let ok = data.iter().all(|b| {
                    b.is_ascii_digit() || b.is_ascii_uppercase() || b" $%*+-./".contains(b)
                });
                if data.is_empty() || !ok {
                    return Err(invalid("CODE39 accepts 0-9, A-Z, space and $%*+-./"));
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
                let ok = data
                    .iter()
                    .all(|b| b.is_ascii_digit() || b"ABCDabcd$+-./:".contains(b));
                if data.is_empty() || !ok {
                    return Err(invalid("CODABAR accepts 0-9, A-D and $+-./:"));
                }
                data.to_vec()
            }
            BarcodeKind::Code93 => {
                if data.is_empty() || !data.is_ascii() {
                    return Err(invalid("CODE93 accepts ASCII 0x00-0x7F"));
                }
                data.to_vec()
            }
            BarcodeKind::Code128 => {
                if !data.is_ascii() {
                    return Err(invalid("CODE128 accepts ASCII 0x00-0x7F"));
                }
                match data {
                    [b'{', b'A' | b'B' | b'C', rest @ ..] => {
                        if rest.is_empty() {
                            return Err(invalid("CODE128 data is empty"));
                        }
                        data.to_vec()
                    }
                    _ => {
                        if data.is_empty() || data.iter().any(|b| *b < 0x20) {
                            return Err(invalid(
                                "CODE128 code set B accepts printable ASCII; \
                                 prefix the data with {A for control characters",
                            ));
                        }
                        let mut out = Vec::with_capacity(data.len() + 2);
                        out.extend_from_slice(b"{B");
                        for &b in data {
                            out.push(b);
                            if b == b'{' {
                                out.push(b'{');
                            }
                        }
                        out
                    }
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
    /// Mode 0 is confirmed on the RP332, where the app uses it to print a
    /// stored logo. The other modes have not been confirmed on that model.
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
}
