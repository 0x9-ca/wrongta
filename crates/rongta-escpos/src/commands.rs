//! ESC/POS command construction.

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

/// Barcode symbologies supported by the standard `GS k` command.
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
    Code128,
}

impl BarcodeKind {
    fn id(self) -> u8 {
        match self {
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

    /// `GS k` - print a barcode.
    pub fn barcode(&mut self, kind: BarcodeKind, data: &[u8], height: u8, width: u8) -> &mut Self {
        // Set height and module width first.
        self.buf.extend_from_slice(&[GS, b'h', height]);
        self.buf.extend_from_slice(&[GS, b'w', width.clamp(1, 6)]);
        self.buf.push(GS);
        self.buf.push(b'k');
        self.buf.push(kind.id());
        self.buf.extend_from_slice(data);
        self.buf.push(0); // NUL terminator
        self
    }

    /// `GS ( k` - print a QR code.
    pub fn qr(&mut self, data: &[u8], module_size: u8, ec: QrErrorCorrection) -> &mut Self {
        let ec_byte = match ec {
            QrErrorCorrection::Low => 48,
            QrErrorCorrection::Medium => 49,
            QrErrorCorrection::Quartile => 50,
            QrErrorCorrection::High => 51,
        };
        // Model
        self.buf.extend_from_slice(&[GS, b'(', b'k', 4, 0, 49, 65, 50, 0]);
        // Module size
        self.buf.extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 67, module_size.clamp(1, 16)]);
        // Error correction
        self.buf.extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 69, ec_byte]);
        // Store data
        let len = data.len() as u16 + 3;
        self.buf.extend_from_slice(&[GS, b'(', b'k', (len & 0xFF) as u8, (len >> 8) as u8, 49, 80, 48]);
        self.buf.extend_from_slice(data);
        // Print
        self.buf.extend_from_slice(&[GS, b'(', b'k', 3, 0, 49, 81, 48]);
        self
    }

    /// `GS v 0` - print a raster bitmap.
    ///
    /// `data` holds rows of `width_bytes` bytes, MSB first, `height` rows.
    pub fn raster(&mut self, width_bytes: u16, height: u16, data: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(&[GS, b'v', b'0', 0]);
        self.buf.push((width_bytes & 0xFF) as u8);
        self.buf.push((width_bytes >> 8) as u8);
        self.buf.push((height & 0xFF) as u8);
        self.buf.push((height >> 8) as u8);
        self.buf.extend_from_slice(data);
        self
    }

    /// `ESC * m nL nH` - print a 24-dot column bitmap (single density).
    pub fn column_bitmap(&mut self, mode: u8, width_dots: u16, data: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(&[
            ESC,
            b'*',
            mode,
            (width_dots & 0xFF) as u8,
            (width_dots >> 8) as u8,
        ]);
        self.buf.extend_from_slice(data);
        self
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
        self.buf.extend_from_slice(&[ESC, b'c', b'5', u8::from(!enabled)]);
        self
    }

    /// `GS ( A` style test print invocation (ESC/POS self test).
    pub fn self_test(&mut self) -> &mut Self {
        self.buf.extend_from_slice(&[GS, b'(', b'A', 2, 0, 0, 2]);
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_basic_sequence() {
        let mut p = EscPos::new();
        p.init().align(Align::Center).bold(true).line("Hello").cut(CutMode::Partial);
        let bytes = p.into_bytes();
        assert_eq!(&bytes[..2], &[ESC, b'@']);
        assert!(bytes.windows(3).any(|w| w == [ESC, b'a', 1]));
        assert!(bytes.windows(3).any(|w| w == [ESC, b'E', 1]));
        assert!(bytes.ends_with(&[GS, b'V', 1]));
    }

    #[test]
    fn qr_uses_length_prefixed_blocks() {
        let mut p = EscPos::new();
        p.qr(b"abc", 4, QrErrorCorrection::Medium);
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
    fn raster_header() {
        let mut p = EscPos::new();
        p.raster(2, 3, &[0xFF; 6]);
        assert_eq!(&p.as_bytes()[..8], &[GS, b'v', b'0', 0, 2, 0, 3, 0]);
    }

    #[test]
    fn barcode_terminated() {
        let mut p = EscPos::new();
        p.barcode(BarcodeKind::Code128, b"{B123", 50, 2);
        let b = p.as_bytes();
        assert_eq!(b[b.len() - 6..], [b'{', b'B', b'1', b'2', b'3', 0]);
    }
}
