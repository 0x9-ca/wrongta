//! ESC/POS decoder: split a byte stream into commands and name them.
//!
//! [`decode`] returns an iterator over [`Command`]s. The commands cover the
//! whole input without gaps, so joining their `bytes` gives the input back.
//! Data with a declared length (images, barcodes, QR codes, logos) is skipped
//! by that length and never read as commands.
//!
//! * A command this module does not know becomes [`Kind::Unknown`] and takes
//!   two bytes, or one if the second byte can start a command itself. Its
//!   parameters, if it has any, then show up as text or control codes.
//! * A command whose bytes are not all there becomes [`Kind::Truncated`]. It
//!   is always the last one. A printer that receives such data waits for the
//!   rest and takes it from whatever is printed next.
//!
//! Known commands are those of the ESC/POS standard, the ones Rongta adds
//! and the configuration frames of [`crate::rp332`]. A name here says what a
//! command is meant to do, not that the RP332 supports it.
//!
//! To decode data that arrives in pieces, collect it in a buffer, handle the
//! first [`complete_len`] bytes and keep the remainder for the next round.

use std::fmt;

use crate::{DLE, ESC, FS, GS};

/// US (0x1F), the introducer of Rongta's configuration frames.
const US: u8 = 0x1F;
/// DC2 (0x12), which Rongta uses for the test page only.
const DC2: u8 = 0x12;

/// One command, control code or run of text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command<'a> {
    /// Position of the first byte in the decoded data.
    pub offset: usize,
    /// All bytes of the command, parameters and data included.
    pub bytes: &'a [u8],
    pub kind: Kind<'a>,
}

/// What a [`Command`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind<'a> {
    /// A run of bytes from `20` up. Which characters they print depends on
    /// the code page and on Chinese mode.
    Text(&'a [u8]),
    /// `LF`: print the line and feed.
    LineFeed,
    /// `CR`: ignored by most printers, a line feed on some.
    CarriageReturn,
    /// `HT`: go to the next tab stop.
    Tab,
    /// `FF`: end of page or label.
    FormFeed,
    /// `CAN`: discard the page in page mode.
    CancelPage,
    /// Any other control code; printers ignore it.
    Control(u8),

    /// `ESC @`: reset all modes and clear the line buffer.
    Init,
    /// `ESC d n`: print and feed `n` lines.
    FeedLines(u8),
    /// `ESC J n`: print and feed `n` dots.
    FeedDots(u8),
    /// `ESC e n`: print and feed `n` lines backwards.
    ReverseLines(u8),
    /// `ESC K n`: print and feed `n` dots backwards.
    ReverseDots(u8),

    /// `ESC a n`: 0 left, 1 centre, 2 right (also as ASCII digits).
    Align(u8),
    /// `ESC E n`.
    Bold(bool),
    /// `ESC G n`: looks like bold.
    DoubleStrike(bool),
    /// `ESC - n`: thickness in dots, 0 to 2.
    Underline(u8),
    /// `ESC 4` / `ESC 5`: not part of ESC/POS, some printers have it.
    Italic(bool),
    /// `GS ! n`: multiples of the character size, 1 to 8.
    Size { width: u8, height: u8 },
    /// `ESC ! n`: font, bold, double size and underline in one byte.
    PrintMode(u8),
    /// `ESC M n`: 0 font A, 1 font B.
    Font(u8),
    /// `ESC SP n`: extra dots to the right of each character.
    CharacterSpacing(u8),
    /// `ESC { n`.
    UpsideDown(bool),
    /// `ESC V n`: characters turned by 90 degrees.
    Rotate(u8),
    /// `GS B n`: white on black.
    Inverse(bool),
    /// `GS b n`.
    Smoothing(bool),

    /// `ESC t n`: see [`crate::codepage`].
    CodePage(u8),
    /// `ESC R n`: national variants of a few ASCII characters.
    CharacterSet(u8),
    /// `FS &` / `FS .`.
    ChineseMode(bool),
    /// `FS ! n`: size and underline of Chinese characters.
    ChinesePrintMode(u8),

    /// `ESC 3 n`, or `ESC 2` for the printer's default (`None`).
    LineSpacing(Option<u8>),
    /// `GS L nL nH`: left margin in dots.
    LeftMargin(u16),
    /// `GS W nL nH`: width of the print area in dots.
    PrintWidth(u16),
    /// `ESC $ nL nH`: position in the line, in dots from the left margin.
    Position(u16),
    /// `ESC \ nL nH`: move the position by this many dots.
    MovePosition(i16),
    /// `GS P x y`: the units of positions and feeds.
    MotionUnits { x: u8, y: u8 },
    /// `ESC D n1 .. NUL`: tab stops in character columns.
    TabStops(&'a [u8]),
    /// `ESC L` (`true`) and `ESC S` (`false`). The RP332 ignores `ESC L`.
    PageMode(bool),

    /// `GS v 0`: raster image, rows of `width_bytes` bytes, leftmost dot in
    /// the high bit. `mode` bit 0 doubles the width, bit 1 the height.
    Raster {
        mode: u8,
        width_bytes: u16,
        rows: u16,
        data: &'a [u8],
    },
    /// `ESC *`: image of one line, columns of 1 or 3 bytes with the top dot
    /// in the high bit.
    ColumnBitmap {
        mode: u8,
        columns: u16,
        data: &'a [u8],
    },
    /// `GS *`: keep an image until the next reset. Columns of
    /// `height_units` bytes, `width_units * 8` of them.
    DefineImage {
        width_units: u8,
        height_units: u8,
        data: &'a [u8],
    },
    /// `GS /`: print that image.
    PrintImage(u8),
    /// `FS p n m`: print stored logo `slot`.
    PrintLogo { slot: u8, mode: u8 },
    /// `FS q n ..`: replace all stored logos. `data` holds `count` images,
    /// each with its size (`xL xH yL yH`, in units of 8 dots) in front.
    DefineLogos { count: u8, data: &'a [u8] },
    /// `GS ( L` / `GS 8 L`: the newer graphics commands. `data` holds the
    /// parameters after the function number.
    Graphics { function: u8, data: &'a [u8] },

    /// `GS h n`: height of the following barcodes in dots.
    BarcodeHeight(u8),
    /// `GS w n`: width of a barcode module in dots.
    BarcodeWidth(u8),
    /// `GS H n`: digits 0 off, 1 above, 2 below, 3 both.
    BarcodeText(u8),
    /// `GS f n`: font of those digits.
    BarcodeTextFont(u8),
    /// `GS k m ..`. `symbology` counts from 0 (UPC-A) as in `m` of the older
    /// form; the newer one (`m` from 65) is reduced to it.
    Barcode { symbology: u8, data: &'a [u8] },
    /// `GS ( k`: two-dimensional codes. `code` is 48 for PDF417 and 49 for
    /// QR; `data` holds the parameters after the function number.
    Symbol {
        code: u8,
        function: u8,
        data: &'a [u8],
    },
    /// `GS Z n`: the code printed by `ESC Z` (Rongta; 1 is QR).
    MatrixKind(u8),
    /// `ESC Z m n k dL dH d..`: print a two-dimensional code (Rongta).
    MatrixCode {
        version: u8,
        level: u8,
        module: u8,
        data: &'a [u8],
    },

    /// `GS V`, `ESC i`, `ESC m`. `feed` is set for the variants that first
    /// move the paper to the cutter and `feed` dots further.
    Cut { full: bool, feed: Option<u8> },
    /// `ESC p m t1 t2`: connector pin 2 or 5, times in units of 2 ms.
    Drawer { pin: u8, on: u8, off: u8 },
    /// `ESC B n t` (Rongta).
    Buzzer { times: u8, duration: u8 },
    /// `ESC c 5 n`.
    PanelButtons(bool),
    /// `GS ( A` and `DC2 T` (Rongta): the built-in self test.
    SelfTest,
    /// `ESC = n`. A printer that is switched off this way ignores everything
    /// except real-time commands until it is switched on again.
    Listening(bool),

    /// The printer answers this, for example `DLE EOT n`.
    Query(&'static str),
    /// Executed as soon as it arrives, ahead of buffered data.
    RealTime(RealTime),
    /// Changes the stored configuration of the printer.
    Setup(&'static str),
    /// Writes other non-volatile memory.
    NvWrite(&'static str),
    /// `1F 77`, which must never reach an RP332. Its length is unknown; only
    /// these two bytes are taken.
    Forbidden,

    /// A known command that none of the kinds above covers.
    Other(&'static str),
    /// Not a command this module knows.
    Unknown,
    /// The data ends inside a command. At least `missing` more bytes belong
    /// to it.
    Truncated { missing: usize },
}

/// Commands the printer executes ahead of everything it has buffered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RealTime {
    /// `DLE ENQ n`: 1 continues after an error, 2 also clears the buffer.
    Recover(u8),
    /// `DLE DC4 1 m t`: drawer pulse of `t` x 100 ms.
    DrawerPulse { pin: u8, time: u8 },
    /// `DLE DC4 2 1 8`.
    PowerOff,
    /// `DLE DC4 3 ..`.
    Buzzer,
    /// `DLE DC4 8 ..`: discard all received data.
    ClearBuffers,
    /// `DLE DC4 7 m`.
    SendStatus,
}

impl RealTime {
    /// Parse a complete real-time command at the start of `data` and return
    /// its length. Used on their own for image data, where a printer may
    /// execute such bytes although they are only dots.
    pub(crate) fn parse(data: &[u8]) -> Option<(usize, RealTime)> {
        Some(match data {
            [DLE, 0x05, n @ (1 | 2), ..] => (3, RealTime::Recover(*n)),
            [DLE, 0x14, 1, m @ (0 | 1), t @ 1..=8, ..] => (
                5,
                RealTime::DrawerPulse {
                    pin: drawer_pin(*m),
                    time: *t,
                },
            ),
            [DLE, 0x14, 2, 1, 8, ..] => (5, RealTime::PowerOff),
            [DLE, 0x14, 8, 1, 3, 20, 1, 6, 2, 8, ..] => (10, RealTime::ClearBuffers),
            _ => return None,
        })
    }

    pub(crate) fn describe(self) -> String {
        match self {
            RealTime::Recover(1) => "at once: continue after an error".into(),
            RealTime::Recover(2) => "at once: clear the buffer and recover from an error".into(),
            RealTime::Recover(_) => "at once: recovery request".into(),
            RealTime::DrawerPulse { pin, time } => {
                format!(
                    "at once: open the drawer on pin {pin}, {} ms",
                    u32::from(time) * 100
                )
            }
            RealTime::PowerOff => "at once: switch the printer off".into(),
            RealTime::Buzzer => "at once: beep".into(),
            RealTime::ClearBuffers => "at once: discard all received data".into(),
            RealTime::SendStatus => "at once: send a status".into(),
        }
    }
}

fn drawer_pin(m: u8) -> u8 {
    if m & 1 == 0 {
        2
    } else {
        5
    }
}

/// Split `data` into commands.
pub fn decode(data: &[u8]) -> Decoder<'_> {
    Decoder { data, at: 0 }
}

/// Number of bytes at the start of `data` that form whole commands. The rest,
/// if any, is the beginning of a command whose end has not arrived yet.
pub fn complete_len(data: &[u8]) -> usize {
    decode(data)
        .find(|c| matches!(c.kind, Kind::Truncated { .. }))
        .map_or(data.len(), |c| c.offset)
}

/// Iterator returned by [`decode`].
#[derive(Debug, Clone)]
pub struct Decoder<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Iterator for Decoder<'a> {
    type Item = Command<'a>;

    fn next(&mut self) -> Option<Command<'a>> {
        let rest = self.data.get(self.at..).filter(|r| !r.is_empty())?;
        let (len, kind) = match parse(rest) {
            // A parser never claims more than there is; the clamp keeps a
            // mistake in one from turning into a panic or an endless loop.
            Ok((len, kind)) => (len.clamp(1, rest.len()), kind),
            Err(needed) => (
                rest.len(),
                Kind::Truncated {
                    missing: needed.saturating_sub(rest.len()).max(1),
                },
            ),
        };
        let command = Command {
            offset: self.at,
            bytes: &rest[..len],
            kind,
        };
        self.at += len;
        Some(command)
    }
}

impl std::iter::FusedIterator for Decoder<'_> {}

/// Length and kind of the command at the start of `d`, or the number of bytes
/// it needs at least when it is cut off.
type Parsed<'a> = Result<(usize, Kind<'a>), usize>;

/// The first `N` bytes, or `Err(N)` when there are fewer.
fn head<const N: usize>(d: &[u8]) -> Result<[u8; N], usize> {
    d.first_chunk::<N>().copied().ok_or(N)
}

/// `len` bytes after `header`, and the length of both.
fn body(d: &[u8], header: usize, len: usize) -> Result<(usize, &[u8]), usize> {
    let end = header.saturating_add(len);
    d.get(header..end).map(|data| (end, data)).ok_or(end)
}

fn le16(low: u8, high: u8) -> u16 {
    u16::from_le_bytes([low, high])
}

fn on(n: u8) -> bool {
    n & 1 != 0
}

fn starts_command(b: u8) -> bool {
    b < 0x20
}

/// An introducer followed by something unknown. If that byte could begin a
/// command or is a control code, only the introducer is skipped.
fn unknown<'a>(second: u8) -> Parsed<'a> {
    Ok((if starts_command(second) { 1 } else { 2 }, Kind::Unknown))
}

fn parse(d: &[u8]) -> Parsed<'_> {
    match d[0] {
        ESC => parse_esc(d),
        GS => parse_gs(d),
        FS => parse_fs(d),
        DLE => parse_dle(d),
        US => parse_us(d),
        // Any other DC2 is a control code without a function.
        DC2 if head(d)? == [DC2, b'T'] => Ok((2, Kind::SelfTest)),
        b'\n' => Ok((1, Kind::LineFeed)),
        b'\r' => Ok((1, Kind::CarriageReturn)),
        b'\t' => Ok((1, Kind::Tab)),
        0x0C => Ok((1, Kind::FormFeed)),
        0x18 => Ok((1, Kind::CancelPage)),
        b @ 0..=0x1F => Ok((1, Kind::Control(b))),
        _ => {
            let len = d.iter().position(|b| *b < 0x20).unwrap_or(d.len());
            Ok((len, Kind::Text(&d[..len])))
        }
    }
}

fn parse_esc(d: &[u8]) -> Parsed<'_> {
    let [_, c] = head(d)?;
    // Commands without parameters.
    let simple = match c {
        b'@' => Kind::Init,
        b'2' => Kind::LineSpacing(None),
        b'4' => Kind::Italic(true),
        b'5' => Kind::Italic(false),
        b'L' => Kind::PageMode(true),
        b'S' => Kind::PageMode(false),
        b'i' => Kind::Cut {
            full: true,
            feed: None,
        },
        b'm' => Kind::Cut {
            full: false,
            feed: None,
        },
        b'v' => Kind::Query("paper sensor status (old form)"),
        b'<' => Kind::Other("return the print head to its start"),
        0x0C => Kind::Other("print the page in page mode"),
        b' ' | b'!' | b'%' | b'-' | b'3' | b'9' | b'=' | b'?' | b'E' | b'G' | b'J' | b'K'
        | b'M' | b'R' | b'T' | b'U' | b'V' | b'a' | b'd' | b'e' | b'r' | b't' | b'u' | b'{' => {
            let [_, _, n] = head(d)?;
            return Ok((3, esc_with_one(c, n)));
        }
        b'$' | b'\\' | b'B' | b'c' => {
            let [_, _, a, b] = head(d)?;
            return Ok((
                4,
                match c {
                    b'$' => Kind::Position(le16(a, b)),
                    b'\\' => Kind::MovePosition(i16::from_le_bytes([a, b])),
                    b'B' => Kind::Buzzer {
                        times: a,
                        duration: b,
                    },
                    _ if a == b'5' => Kind::PanelButtons(!on(b)),
                    _ => Kind::Other("paper sensor selection"),
                },
            ));
        }
        b'p' => {
            let [_, _, m, on, off] = head(d)?;
            return Ok((
                5,
                Kind::Drawer {
                    pin: drawer_pin(m),
                    on,
                    off,
                },
            ));
        }
        b'C' => {
            let _: [u8; 5] = head(d)?;
            return Ok((5, Kind::Other("beep and flash the alarm light")));
        }
        b'W' => {
            let _: [u8; 10] = head(d)?;
            return Ok((10, Kind::Other("print area in page mode")));
        }
        b'*' => return parse_column_bitmap(d),
        b'D' => return parse_tab_stops(d),
        b'&' => return parse_user_characters(d),
        b'(' => {
            let [_, _, f, low, high] = head(d)?;
            let (len, _) = body(d, 5, le16(low, high).into())?;
            return Ok((
                len,
                Kind::Other(if f == b'A' {
                    "beep"
                } else {
                    "extended function"
                }),
            ));
        }
        b'Z' => {
            let [_, _, version, level, module, low, high] = head(d)?;
            let (len, data) = body(d, 7, le16(low, high).into())?;
            return Ok((
                len,
                Kind::MatrixCode {
                    version,
                    level,
                    module,
                    data,
                },
            ));
        }
        _ => return unknown(c),
    };
    Ok((2, simple))
}

fn esc_with_one<'a>(c: u8, n: u8) -> Kind<'a> {
    match c {
        b' ' => Kind::CharacterSpacing(n),
        b'!' => Kind::PrintMode(n),
        b'-' => Kind::Underline(n),
        b'3' => Kind::LineSpacing(Some(n)),
        b'E' => Kind::Bold(on(n)),
        b'G' => Kind::DoubleStrike(on(n)),
        b'J' => Kind::FeedDots(n),
        b'K' => Kind::ReverseDots(n),
        b'M' => Kind::Font(n),
        b'R' => Kind::CharacterSet(n),
        b'V' => Kind::Rotate(n),
        b'a' => Kind::Align(n),
        b'd' => Kind::FeedLines(n),
        b'e' => Kind::ReverseLines(n),
        b't' => Kind::CodePage(n),
        b'{' => Kind::UpsideDown(on(n)),
        b'u' => Kind::Query("drawer status"),
        b'=' => Kind::Listening(on(n)),
        b'%' => Kind::Other("user-defined characters on or off"),
        b'9' => Kind::Other("encoding of Chinese characters"),
        b'?' => Kind::Other("delete a user-defined character"),
        b'T' => Kind::Other("print direction in page mode"),
        b'U' => Kind::Other("one-way printing"),
        _ => Kind::Other("print colour"),
    }
}

/// `ESC * m nL nH d..`: 1 byte per column for the 8-dot modes, 3 for the
/// 24-dot modes.
fn parse_column_bitmap(d: &[u8]) -> Parsed<'_> {
    let [_, _, mode] = head(d)?;
    let bytes_per_column = match mode {
        0 | 1 => 1,
        32 | 33 => 3,
        // Printers print what follows an unknown mode as text.
        _ => return Ok((3, Kind::Unknown)),
    };
    let [_, _, _, low, high] = head(d)?;
    let columns = le16(low, high);
    let (len, data) = body(d, 5, usize::from(columns) * bytes_per_column)?;
    Ok((
        len,
        Kind::ColumnBitmap {
            mode,
            columns,
            data,
        },
    ))
}

/// `ESC D n1 .. nk NUL`: at most 32 rising columns. A value that does not
/// rise ends the list and is ordinary data again.
fn parse_tab_stops(d: &[u8]) -> Parsed<'_> {
    let mut last = 0;
    for i in 0..=32 {
        match d.get(2 + i) {
            None => return Err(d.len() + 1),
            Some(0) => return Ok((3 + i, Kind::TabStops(&d[2..2 + i]))),
            Some(&n) if n > last && i < 32 => last = n,
            Some(_) => return Ok((2 + i, Kind::TabStops(&d[2..2 + i]))),
        }
    }
    unreachable!("the 33rd value always ends the list")
}

/// `ESC & y c1 c2 [x d..]..`: `y` bytes for each of `x` columns, for every
/// character from `c1` to `c2`.
fn parse_user_characters(d: &[u8]) -> Parsed<'_> {
    let [_, _, y, first, last] = head(d)?;
    if first > last {
        return Ok((5, Kind::Unknown));
    }
    let mut len = 5;
    for _ in first..=last {
        let x = *d.get(len).ok_or(len + 1)?;
        len = body(d, len + 1, usize::from(x) * usize::from(y))?.0;
    }
    Ok((len, Kind::Other("define user-defined characters")))
}

fn parse_gs(d: &[u8]) -> Parsed<'_> {
    let [_, c] = head(d)?;
    match c {
        b'!' | b'/' | b'B' | b'E' | b'H' | b'I' | b'T' | b'Z' | b'a' | b'b' | b'f' | b'h'
        | b'r' | b'w' | b'x' => {
            let [_, _, n] = head(d)?;
            Ok((3, gs_with_one(c, n)))
        }
        b'L' | b'W' | b'P' | b'$' | b'\\' => {
            let [_, _, a, b] = head(d)?;
            Ok((
                4,
                match c {
                    b'L' => Kind::LeftMargin(le16(a, b)),
                    b'W' => Kind::PrintWidth(le16(a, b)),
                    b'P' => Kind::MotionUnits { x: a, y: b },
                    _ => Kind::Other("vertical position in page mode"),
                },
            ))
        }
        b'V' => parse_cut(d),
        b'k' => parse_barcode(d),
        b'v' => {
            let [_, _, zero] = head(d)?;
            if zero != b'0' {
                return unknown(c);
            }
            let [_, _, _, mode, xl, xh, yl, yh] = head(d)?;
            let (width_bytes, rows) = (le16(xl, xh), le16(yl, yh));
            let size = usize::from(width_bytes).saturating_mul(usize::from(rows));
            let (len, data) = body(d, 8, size)?;
            Ok((
                len,
                Kind::Raster {
                    mode,
                    width_bytes,
                    rows,
                    data,
                },
            ))
        }
        b'*' => {
            let [_, _, width_units, height_units] = head(d)?;
            let size = usize::from(width_units) * usize::from(height_units) * 8;
            let (len, data) = body(d, 4, size)?;
            Ok((
                len,
                Kind::DefineImage {
                    width_units,
                    height_units,
                    data,
                },
            ))
        }
        b'(' => {
            let [_, _, f, low, high] = head(d)?;
            let (len, data) = body(d, 5, le16(low, high).into())?;
            Ok((len, gs_function(f, data)))
        }
        b'8' => {
            let [_, _, l] = head(d)?;
            if l != b'L' {
                return unknown(c);
            }
            let [_, _, _, p1, p2, p3, p4] = head(d)?;
            let size = usize::try_from(u32::from_le_bytes([p1, p2, p3, p4])).unwrap_or(usize::MAX);
            let (len, data) = body(d, 7, size)?;
            Ok((len, gs_function(b'L', data)))
        }
        b'^' => {
            let _: [u8; 5] = head(d)?;
            Ok((5, Kind::Other("run the macro")))
        }
        b'z' => {
            let _: [u8; 5] = head(d)?;
            Ok((5, Kind::Other("waiting times for paper")))
        }
        b'g' => {
            let [_, _, f, _, _, _] = head(d)?;
            Ok((
                6,
                if f == b'0' {
                    Kind::NvWrite("reset a maintenance counter")
                } else {
                    Kind::Query("maintenance counter")
                },
            ))
        }
        b'C' => parse_counter(d),
        b':' => Ok((2, Kind::Other("start or end a macro"))),
        b'c' => Ok((2, Kind::Other("print the counter"))),
        0x0C => Ok((2, Kind::Other("feed to the next label"))),
        0x05 => Ok((2, Kind::Query("status (old real-time form)"))),
        _ => unknown(c),
    }
}

fn gs_with_one<'a>(c: u8, n: u8) -> Kind<'a> {
    match c {
        b'!' => Kind::Size {
            width: ((n >> 4) & 7) + 1,
            height: (n & 7) + 1,
        },
        b'/' => Kind::PrintImage(n),
        b'B' => Kind::Inverse(on(n)),
        b'H' => Kind::BarcodeText(n),
        b'I' => Kind::Query("printer information"),
        b'Z' => Kind::MatrixKind(n),
        b'a' => Kind::Query("automatic status messages"),
        b'b' => Kind::Smoothing(on(n)),
        b'f' => Kind::BarcodeTextFont(n),
        b'h' => Kind::BarcodeHeight(n),
        b'r' => Kind::Query("paper or drawer status"),
        b'w' => Kind::BarcodeWidth(n),
        b'E' => Kind::Other("print head control"),
        b'x' => Kind::Other("left margin of barcodes"),
        _ => Kind::Other("go to the start of the line"),
    }
}

fn parse_cut(d: &[u8]) -> Parsed<'_> {
    let [_, _, m] = head(d)?;
    match m {
        0 | 1 | b'0' | b'1' => Ok((
            3,
            Kind::Cut {
                full: !on(m),
                feed: None,
            },
        )),
        // 65/66 cut now; 97/98 and 103/104 are later additions that cut at a
        // set position or feed back afterwards.
        65 | 66 | 97 | 98 | 103 | 104 => {
            let [_, _, _, n] = head(d)?;
            Ok((
                4,
                Kind::Cut {
                    full: matches!(m, 65 | 97 | 103),
                    feed: Some(n),
                },
            ))
        }
        _ => Ok((3, Kind::Unknown)),
    }
}

/// Number of symbologies of `GS k`, 0 (UPC-A) to 14.
const SYMBOLOGIES: u8 = 15;

fn parse_barcode(d: &[u8]) -> Parsed<'_> {
    let [_, _, m] = head(d)?;
    match m {
        // The older form ends with NUL. A printer stops at the first byte
        // that no such barcode can contain and prints the rest as text, so a
        // stray `GS k` must not swallow everything up to some distant NUL.
        0..=6 => match d[3..].iter().position(|b| !matches!(b, 0x20..=0x7E)) {
            None => Err(d.len() + 1),
            Some(n) if d[3 + n] == 0 => Ok((
                4 + n,
                Kind::Barcode {
                    symbology: m,
                    data: &d[3..3 + n],
                },
            )),
            Some(_) => Ok((3, Kind::Unknown)),
        },
        65.. if m - 65 < SYMBOLOGIES => {
            let [_, _, _, n] = head(d)?;
            let (len, data) = body(d, 4, n.into())?;
            Ok((
                len,
                Kind::Barcode {
                    symbology: m - 65,
                    data,
                },
            ))
        }
        _ => Ok((3, Kind::Unknown)),
    }
}

/// `GS C 0 m n`, `GS C 1 ..`, `GS C 2 nL nH` and `GS C ; .. ;` set up the
/// serial number counter. The last form holds five decimal numbers, each
/// ended by `;`.
fn parse_counter(d: &[u8]) -> Parsed<'_> {
    let [_, _, f] = head(d)?;
    let kind = Kind::Other("set up the counter");
    match f {
        b'0' | b'2' => head::<5>(d).map(|_| (5, kind)),
        b'1' => head::<9>(d).map(|_| (9, kind)),
        b';' => {
            let mut left = 5;
            for (i, b) in d.iter().enumerate().skip(3) {
                match b {
                    b';' => left -= 1,
                    b'0'..=b'9' => {}
                    _ => return Ok((3, Kind::Unknown)),
                }
                if left == 0 {
                    return Ok((i + 1, kind));
                }
            }
            Err(d.len() + 1)
        }
        _ => unknown(b'C'),
    }
}

/// `GS ( f pL pH data`.
fn gs_function(f: u8, data: &[u8]) -> Kind<'_> {
    // Function numbers below 48 have a second form as ASCII digits.
    let digit = |n: u8| if n >= 48 { n - 48 } else { n };
    match (f, data) {
        (b'A', _) => Kind::SelfTest,
        (b'k', [code, function, rest @ ..]) => Kind::Symbol {
            code: *code,
            function: *function,
            data: rest,
        },
        (b'L', [_, 65..=68, ..]) => Kind::NvWrite("store or delete graphics"),
        (b'L', [_, function, rest @ ..]) => Kind::Graphics {
            function: *function,
            data: rest,
        },
        (b'E', [4 | 6 | 12 | 14, ..]) => Kind::Query("read a printer setting"),
        (b'E', _) => Kind::Setup("printer settings (GS ( E)"),
        (b'F', _) => Kind::Setup("black mark positions"),
        (b'C', [_, n, ..]) if matches!(digit(*n), 0 | 1 | 6) => {
            Kind::NvWrite("store or delete user data")
        }
        (b'C', _) => Kind::Query("read user data"),
        (b'M', [n, ..]) if matches!(digit(*n), 1 | 3) => Kind::NvWrite("save the current modes"),
        (b'M', _) => Kind::Other("load saved modes"),
        (b'H', _) => Kind::Query("report when printing has finished"),
        (b'K', _) => Kind::Other("print density or speed"),
        (b'D', _) => Kind::Other("real-time commands on or off"),
        _ => Kind::Other("extended function"),
    }
}

fn parse_fs(d: &[u8]) -> Parsed<'_> {
    let [_, c] = head(d)?;
    match c {
        b'&' => Ok((2, Kind::ChineseMode(true))),
        b'.' => Ok((2, Kind::ChineseMode(false))),
        b'!' => {
            let [_, _, n] = head(d)?;
            Ok((3, Kind::ChinesePrintMode(n)))
        }
        b'-' | b'C' | b'W' => {
            let _: [u8; 3] = head(d)?;
            Ok((3, Kind::Other("mode of Chinese characters")))
        }
        b'S' => {
            let _: [u8; 4] = head(d)?;
            Ok((4, Kind::Other("spacing of Chinese characters")))
        }
        b'?' => {
            let _: [u8; 4] = head(d)?;
            Ok((4, Kind::Other("delete a user-defined Chinese character")))
        }
        b'2' => {
            let (len, _) = body(d, 4, 72)?;
            Ok((len, Kind::Other("define a Chinese character")))
        }
        b'p' => {
            let [_, _, slot, mode] = head(d)?;
            Ok((4, Kind::PrintLogo { slot, mode }))
        }
        b'q' => {
            let [_, _, count] = head(d)?;
            let mut len = 3;
            for _ in 0..count {
                let size = d.get(len..).unwrap_or_default();
                let [xl, xh, yl, yh] = head(size).map_err(|n| len + n)?;
                let dots = usize::from(le16(xl, xh)).saturating_mul(le16(yl, yh).into());
                len = body(d, len + 4, dots.saturating_mul(8))?.0;
            }
            Ok((
                len,
                Kind::DefineLogos {
                    count,
                    data: &d[3..len],
                },
            ))
        }
        b'g' => {
            let [_, _, f, _, _, _, _, _, low, high] = head(d)?;
            if f == b'1' {
                let (len, _) = body(d, 10, le16(low, high).into())?;
                Ok((len, Kind::NvWrite("store user data")))
            } else {
                Ok((10, Kind::Query("read user data")))
            }
        }
        b'(' => {
            let [_, _, f, low, high] = head(d)?;
            let (len, _) = body(d, 5, le16(low, high).into())?;
            Ok((
                len,
                if f == b'E' {
                    Kind::Setup("stored header and footer logo")
                } else {
                    Kind::Other("extended function")
                },
            ))
        }
        _ => unknown(c),
    }
}

fn parse_dle(d: &[u8]) -> Parsed<'_> {
    let [_, c] = head(d)?;
    match c {
        0x04 => {
            let [_, _, n] = head(d)?;
            // The ink and MICR variants carry a second parameter.
            let len = if matches!(n, 7 | 8 | 18) { 4 } else { 3 };
            body(d, 0, len)?;
            Ok((len, Kind::Query("status, answered at once")))
        }
        0x05 => {
            let [_, _, n] = head(d)?;
            Ok((3, Kind::RealTime(RealTime::Recover(n))))
        }
        0x14 => {
            let [_, _, f] = head(d)?;
            let (len, what) = match f {
                1 => {
                    let [_, _, _, m, time] = head(d)?;
                    let pin = drawer_pin(m);
                    (5, RealTime::DrawerPulse { pin, time })
                }
                2 => (5, RealTime::PowerOff),
                3 => (8, RealTime::Buzzer),
                7 => (4, RealTime::SendStatus),
                8 => (10, RealTime::ClearBuffers),
                _ => return Ok((2, Kind::Unknown)),
            };
            body(d, 0, len)?;
            Ok((len, Kind::RealTime(what)))
        }
        _ => unknown(c),
    }
}

/// Rongta's configuration frames. Lengths and meanings are those of
/// [`crate::rp332`]; for frames that module does not build, the length is the
/// one PrinterTool sends.
fn parse_us(d: &[u8]) -> Parsed<'_> {
    let [_, c] = head(d)?;
    let (len, what) = match c {
        b'w' => return Ok((2, Kind::Forbidden)),
        b's' => (11, "baud rate, code page, density, font and more"),
        b'r' => (3, "automatic reprint"),
        b't' => (3, "beep after printing"),
        b'h' => (5, "heating time"),
        b'i' => (6, "IP address"),
        b'%' => (7, "subnet mask or gateway"),
        b'm' => (8, "MAC address"),
        b'p' => (5, "Ethernet speed"),
        b'b' => {
            let [_, _, f] = head(d)?;
            if f != b'D' {
                return unknown(c);
            }
            (4, "DHCP")
        }
        ESC => {
            let [_, _, us] = head(d)?;
            if us != US {
                return Ok((1, Kind::Unknown));
            }
            let [_, _, _, f] = head(d)?;
            match f {
                0x19 => {
                    let [_, _, _, _, a, _] = head(d)?;
                    if a == 0 {
                        return Ok((6, Kind::Query("cutter count and mileage")));
                    }
                    (6, "sound and light alarm")
                }
                0x80 => (8, "black mark mode"),
                0x81 => (9, "black mark length"),
                0x82 => (9, "black mark width"),
                0x96 => (11, "print speed"),
                0xA4 => (11, "print width mode"),
                0xFE => (5, "vendor setting"),
                0x83 => (6, "vendor setting"),
                0x1C | 0x1E => (7, "vendor setting"),
                0xEE | 0xF4 => (8, "vendor setting"),
                0xA0 | 0xDC => (11, "vendor setting"),
                // Take only the prefix, so that `1F xx` is judged on its own:
                // it can be `1F 77`.
                _ => return Ok((2, Kind::Unknown)),
            }
        }
        _ => return unknown(c),
    };
    body(d, 0, len)?;
    Ok((len, Kind::Setup(what)))
}

impl<'a> Command<'a> {
    /// The data the command carries and the printer takes as it is: text,
    /// pixels, barcode or QR content. Empty for commands without any.
    pub fn payload(&self) -> &'a [u8] {
        match self.kind {
            Kind::Text(data)
            | Kind::TabStops(data)
            | Kind::Raster { data, .. }
            | Kind::ColumnBitmap { data, .. }
            | Kind::DefineImage { data, .. }
            | Kind::DefineLogos { data, .. }
            | Kind::Graphics { data, .. }
            | Kind::Barcode { data, .. }
            | Kind::Symbol { data, .. }
            | Kind::MatrixCode { data, .. } => data,
            _ => &[],
        }
    }

    /// The command in the notation of printer manuals, parameters in decimal:
    /// `ESC a 1`, `GS V 66 0`. Longer data is given as a byte count and text
    /// in quotes.
    pub fn notation(&self) -> String {
        const SHOWN: usize = 14;
        let (first, rest) = match (self.kind, self.bytes) {
            (Kind::Text(text), _) => return quoted(text),
            (_, [first, rest @ ..]) => (*first, rest),
            _ => return String::new(),
        };
        let mut out = control_name(first);
        let mut params = rest;
        if matches!(first, ESC | GS | FS | DLE | US) || self.kind == Kind::SelfTest {
            if let [c, more @ ..] = rest {
                out.push(' ');
                out.push_str(&match c {
                    b' ' => "SP".to_string(),
                    b'!'..=b'~' => char::from(*c).to_string(),
                    c => control_name(*c),
                });
                params = more;
                // The second letter of `GS ( k`, `GS 8 L` and `GS v 0`.
                if matches!((first, c), (ESC | GS | FS, b'(') | (GS, b'8' | b'v')) {
                    if let [f @ b'!'..=b'~', more @ ..] = more {
                        out.push(' ');
                        out.push(char::from(*f));
                        params = more;
                    }
                }
            }
        }
        let payload = self.payload().len();
        let shown = params.len().saturating_sub(payload).min(SHOWN);
        // Short payloads such as tab stops are easier to read as numbers.
        let shown = if params.len() <= SHOWN {
            params.len()
        } else {
            shown
        };
        for b in &params[..shown] {
            out.push_str(&format!(" {b}"));
        }
        if params.len() > shown {
            out.push_str(&format!(" [{} bytes]", params.len() - shown));
        }
        out
    }

    /// What the command does, in a few words.
    pub fn describe(&self) -> String {
        let switch = |what: &str, on: bool| format!("{what} {}", if on { "on" } else { "off" });
        match self.kind {
            Kind::Text(text) => format!("text, {}", count(text.len(), "byte")),
            Kind::LineFeed => "print the line and feed".into(),
            Kind::CarriageReturn => "carriage return, ignored by most printers".into(),
            Kind::Tab => "go to the next tab stop".into(),
            Kind::FormFeed => "end of the page or label".into(),
            Kind::CancelPage => "discard the page in page mode".into(),
            Kind::Control(_) => "control code without a function".into(),
            Kind::Init => "reset all modes".into(),
            Kind::FeedLines(n) => format!("feed {}", count(n.into(), "line")),
            Kind::FeedDots(n) => format!("feed {}", count(n.into(), "dot")),
            Kind::ReverseLines(n) => format!("feed back {}", count(n.into(), "line")),
            Kind::ReverseDots(n) => format!("feed back {}", count(n.into(), "dot")),
            Kind::Align(n) => match n {
                0 | b'0' => "align left".into(),
                1 | b'1' => "align centre".into(),
                2 | b'2' => "align right".into(),
                _ => "alignment, value out of range".into(),
            },
            Kind::Bold(on) => switch("bold", on),
            Kind::DoubleStrike(on) => switch("double strike", on),
            Kind::Underline(n) => match n {
                0 | b'0' => "underline off".into(),
                1 | b'1' => "underline 1 dot".into(),
                2 | b'2' => "underline 2 dots".into(),
                _ => "underline, value out of range".into(),
            },
            Kind::Italic(on) => switch("italic", on),
            Kind::Size { width, height } => format!("character size {width} x {height}"),
            Kind::PrintMode(n) => {
                let mut s = format!("print mode: font {}", if n & 1 == 0 { 'A' } else { 'B' });
                for (bit, name) in [
                    (0x08, "bold"),
                    (0x10, "double height"),
                    (0x20, "double width"),
                    (0x80, "underline"),
                ] {
                    if n & bit != 0 {
                        s.push_str(", ");
                        s.push_str(name);
                    }
                }
                s
            }
            Kind::Font(n) => match n {
                0 | b'0' => "font A".into(),
                1 | b'1' => "font B".into(),
                n => format!("font number {n}"),
            },
            Kind::CharacterSpacing(n) => format!("{} between characters", count(n.into(), "dot")),
            Kind::UpsideDown(on) => switch("upside-down printing", on),
            Kind::Rotate(n) => switch("characters turned by 90 degrees", n != 0 && n != b'0'),
            Kind::Inverse(on) => switch("white on black", on),
            Kind::Smoothing(on) => switch("smoothing", on),
            Kind::CodePage(n) => match crate::codepage::CodePage::from_number(n) {
                Some(page) => format!("code page {page}"),
                None => format!("code page number {n}"),
            },
            Kind::CharacterSet(n) => format!("national character set {n}"),
            Kind::ChineseMode(on) => switch("Chinese mode", on),
            Kind::ChinesePrintMode(_) => "mode of Chinese characters".into(),
            Kind::LineSpacing(None) => "default line spacing".into(),
            Kind::LineSpacing(Some(n)) => format!("line spacing {}", count(n.into(), "dot")),
            Kind::LeftMargin(n) => format!("left margin {}", count(n.into(), "dot")),
            Kind::PrintWidth(n) => format!("print width {}", count(n.into(), "dot")),
            Kind::Position(n) => format!("go to dot {n} of the line"),
            Kind::MovePosition(n) => format!("move by {n} dots"),
            Kind::MotionUnits { x, y } => format!("motion units 1/{x} and 1/{y} inch"),
            Kind::TabStops([]) => "remove all tab stops".into(),
            Kind::TabStops(stops) => format!("set {}", count(stops.len(), "tab stop")),
            Kind::PageMode(true) => "page mode (the RP332 ignores it)".into(),
            Kind::PageMode(false) => "standard mode".into(),
            Kind::Raster {
                mode,
                width_bytes,
                rows,
                ..
            } => {
                let mut s = format!("image, {} x {rows} dots", u32::from(width_bytes) * 8);
                if mode & 3 != 0 {
                    s.push_str(", enlarged");
                }
                s
            }
            Kind::ColumnBitmap { mode, columns, .. } => {
                let dots = if mode >= 32 { 24 } else { 8 };
                format!("image line, {columns} columns of {dots} dots")
            }
            Kind::DefineImage {
                width_units,
                height_units,
                ..
            } => format!(
                "load an image, {} x {} dots",
                u32::from(width_units) * 8,
                u32::from(height_units) * 8
            ),
            Kind::PrintImage(_) => "print the loaded image".into(),
            Kind::PrintLogo { slot, .. } => format!("print stored logo {slot}"),
            Kind::DefineLogos { count: n, .. } => {
                format!("replace all stored logos with {}", count(n.into(), "logo"))
            }
            Kind::Graphics { function, .. } => match function {
                2 | 50 => "print the loaded graphics".into(),
                69 | 85 => "print stored graphics".into(),
                112 | 113 => "load graphics".into(),
                n => format!("graphics function {n}"),
            },
            Kind::BarcodeHeight(n) => format!("barcode height {}", count(n.into(), "dot")),
            Kind::BarcodeWidth(n) => format!("barcode module width {}", count(n.into(), "dot")),
            Kind::BarcodeText(n) => match n {
                0 | b'0' => "no digits at barcodes".into(),
                1 | b'1' => "digits above barcodes".into(),
                2 | b'2' => "digits below barcodes".into(),
                3 | b'3' => "digits above and below barcodes".into(),
                _ => "digits at barcodes, value out of range".into(),
            },
            Kind::BarcodeTextFont(n) => {
                format!("barcode digits in font {}", if on(n) { 'B' } else { 'A' })
            }
            Kind::Barcode { symbology, data } => {
                format!("{} barcode {}", symbology_name(symbology), quoted(data))
            }
            Kind::Symbol {
                code,
                function,
                data,
            } => describe_symbol(code, function, data),
            Kind::MatrixKind(n) => match n {
                1 => "ESC Z prints QR codes".into(),
                n => format!("ESC Z prints code type {n}"),
            },
            Kind::MatrixCode { data, .. } => {
                format!("print a two-dimensional code {}", quoted(data))
            }
            Kind::Cut { full, feed } => {
                let cut = if full { "full cut" } else { "partial cut" };
                match feed {
                    None => cut.into(),
                    Some(0) => format!("feed to the cutter, {cut}"),
                    Some(n) => {
                        format!(
                            "feed to the cutter and {} more, {cut}",
                            count(n.into(), "dot")
                        )
                    }
                }
            }
            Kind::Drawer { pin, on, off } => format!(
                "open the drawer on pin {pin}, {} ms on, {} ms off",
                u32::from(on) * 2,
                u32::from(off) * 2
            ),
            Kind::Buzzer { times, duration } => {
                format!("beep {}, length {duration}", count(times.into(), "time"))
            }
            Kind::PanelButtons(on) => switch("panel buttons", on),
            Kind::SelfTest => "print the self test".into(),
            Kind::Listening(true) => "listen to the computer".into(),
            Kind::Listening(false) => "IGNORE EVERYTHING until ESC = 1".into(),
            Kind::Query(what) => format!("query: {what}"),
            Kind::RealTime(what) => what.describe(),
            Kind::Setup(what) => format!("CHANGES THE PRINTER'S SETTINGS: {what}"),
            Kind::NvWrite(what) => format!("WRITES PRINTER MEMORY: {what}"),
            Kind::Forbidden => "FORBIDDEN on the RP332: Wi-Fi or 76 mm paper mode".into(),
            Kind::Other(what) => what.into(),
            Kind::Unknown => "unknown command".into(),
            Kind::Truncated { missing } => {
                format!(
                    "INCOMPLETE: at least {} missing",
                    count(missing, "more byte")
                )
            }
        }
    }
}

/// One line for a listing: offset, notation and description.
impl fmt::Display for Command<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:06}  {:<28}  {}",
            self.offset,
            self.notation(),
            self.describe()
        )
    }
}

/// Name of the symbology `GS k` calls `n` (counted from 0).
pub(crate) fn symbology_name(n: u8) -> &'static str {
    match n {
        0 => "UPC-A",
        1 => "UPC-E",
        2 => "EAN-13",
        3 => "EAN-8",
        4 => "CODE39",
        5 => "ITF",
        6 => "CODABAR",
        7 => "CODE93",
        8 => "CODE128",
        _ => "GS1",
    }
}

fn describe_symbol(code: u8, function: u8, data: &[u8]) -> String {
    let name = match code {
        48 => "PDF417",
        49 => "QR code",
        50 => "MaxiCode",
        51 => "GS1 DataBar",
        52 => "composite code",
        53 => "Aztec code",
        54 => "Data Matrix",
        _ => "two-dimensional code",
    };
    match (function, data) {
        (80, [_, content @ ..]) => format!("{name}: load {}", quoted(content)),
        (81, _) => format!("print the {name}"),
        (82, _) => format!("{name}: report its size"),
        (67, [n, ..]) if code == 49 => format!("{name}: module size {n}"),
        (69, [n, ..]) if code == 49 => format!(
            "{name}: error correction {}",
            match n {
                48 => "L",
                49 => "M",
                50 => "Q",
                51 => "H",
                _ => "out of range",
            }
        ),
        (n, _) => format!("{name}: set option {n}"),
    }
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Bytes as a quoted string, other than ASCII as `\xNN`, shortened.
fn quoted(bytes: &[u8]) -> String {
    const SHOWN: usize = 48;
    let shown = &bytes[..bytes.len().min(SHOWN)];
    let more = if bytes.len() > SHOWN { "..." } else { "" };
    format!("\"{}{more}\"", shown.escape_ascii())
}

fn control_name(b: u8) -> String {
    match b {
        0x00 => "NUL",
        0x04 => "EOT",
        0x05 => "ENQ",
        0x07 => "BEL",
        0x09 => "HT",
        0x0A => "LF",
        0x0C => "FF",
        0x0D => "CR",
        0x10 => "DLE",
        0x12 => "DC2",
        0x14 => "DC4",
        0x18 => "CAN",
        0x1B => "ESC",
        0x1C => "FS",
        0x1D => "GS",
        0x1F => "US",
        b => return format!("{b:02X}h"),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::{self, Rng};
    use crate::rp332::{self, Duplex, NvLogo, PaperSave};
    use crate::{Align, BarcodeKind, CutMode, EscPos, QrErrorCorrection};

    fn kinds(data: &[u8]) -> Vec<Kind<'_>> {
        decode(data).map(|c| c.kind).collect()
    }

    /// The kind of data that must be exactly one command.
    fn one(data: &[u8]) -> Kind<'_> {
        let all: Vec<_> = decode(data).collect();
        assert_eq!(all.len(), 1, "{data:02X?} gives {all:?}");
        assert_eq!(all[0].bytes, data);
        all[0].kind
    }

    fn built(f: impl FnOnce(&mut EscPos)) -> Vec<u8> {
        let mut p = EscPos::new();
        f(&mut p);
        p.into_bytes()
    }

    #[test]
    fn every_builder_command_is_known() {
        type Build = fn(&mut EscPos);
        let cases: [(Build, Kind<'static>); 27] = [
            (|p| _ = p.init(), Kind::Init),
            (|p| _ = p.feed(1), Kind::LineFeed),
            (|p| _ = p.feed_lines(3), Kind::FeedLines(3)),
            (|p| _ = p.feed_dots(88), Kind::FeedDots(88)),
            (|p| _ = p.align(Align::Center), Kind::Align(1)),
            (|p| _ = p.bold(true), Kind::Bold(true)),
            (|p| _ = p.underline(2), Kind::Underline(2)),
            (|p| _ = p.italic(true), Kind::Italic(true)),
            (|p| _ = p.italic(false), Kind::Italic(false)),
            (
                |p| _ = p.size(3, 3),
                Kind::Size {
                    width: 3,
                    height: 3,
                },
            ),
            (|p| _ = p.font(1), Kind::Font(1)),
            (|p| _ = p.chinese_mode(true), Kind::ChineseMode(true)),
            (|p| _ = p.chinese_mode(false), Kind::ChineseMode(false)),
            (|p| _ = p.inverse(true), Kind::Inverse(true)),
            (|p| _ = p.code_page(16), Kind::CodePage(16)),
            (|p| _ = p.line_spacing(40), Kind::LineSpacing(Some(40))),
            (
                |p| _ = p.cut(CutMode::Full),
                Kind::Cut {
                    full: true,
                    feed: None,
                },
            ),
            (
                |p| _ = p.cut(CutMode::Partial),
                Kind::Cut {
                    full: false,
                    feed: None,
                },
            ),
            (
                |p| _ = p.feed_and_cut(CutMode::Partial, 9),
                Kind::Cut {
                    full: false,
                    feed: Some(9),
                },
            ),
            (
                |p| _ = p.raw(&[0x1B, 0x70, 0, 25, 255]),
                Kind::Drawer {
                    pin: 2,
                    on: 25,
                    off: 255,
                },
            ),
            (
                |p| _ = p.raw(&[0x1B, 0x42, 3, 2]),
                Kind::Buzzer {
                    times: 3,
                    duration: 2,
                },
            ),
            (|p| _ = p.status_request(4), {
                Kind::Query("status, answered at once")
            }),
            (
                |p| _ = p.raw(&[0x1D, 0x72, 1]),
                Kind::Query("paper or drawer status"),
            ),
            (
                |p| _ = p.raw(&[0x1B, 0x76]),
                Kind::Query("paper sensor status (old form)"),
            ),
            (|p| _ = p.panel_buttons(false), Kind::PanelButtons(false)),
            (|p| _ = p.self_test(), Kind::SelfTest),
            (
                |p| _ = p.nv_image(2, 0).unwrap(),
                Kind::PrintLogo { slot: 2, mode: 0 },
            ),
        ];
        for (build, want) in cases {
            assert_eq!(one(&built(build)), want);
        }
    }

    #[test]
    fn images_and_codes_are_skipped_by_their_length() {
        // The pixels contain ESC @, a cut and the forbidden prefix.
        let pixels = [0x1B, 0x40, 0x1D, 0x56, 0x00, 0x1F, 0x77, 0x10];
        let data = built(|p| _ = p.raster(2, 4, &pixels).unwrap());
        assert_eq!(
            one(&data),
            Kind::Raster {
                mode: 0,
                width_bytes: 2,
                rows: 4,
                data: &pixels
            }
        );
        let data = built(|p| _ = p.column_bitmap(33, 2, &pixels[..6]).unwrap());
        assert!(matches!(
            one(&data),
            Kind::ColumnBitmap {
                mode: 33,
                columns: 2,
                ..
            }
        ));

        let data = built(|p| _ = p.barcode(BarcodeKind::Code128, b"{B12", 50, 2).unwrap());
        assert_eq!(
            kinds(&data),
            [
                Kind::BarcodeHeight(50),
                Kind::BarcodeWidth(2),
                Kind::Barcode {
                    symbology: 8,
                    data: b"{B12"
                }
            ]
        );

        let data = built(|p| _ = p.qr(b"\x1D\x56\x00", 4, QrErrorCorrection::High).unwrap());
        let codes = kinds(&data);
        assert_eq!(codes.len(), 5);
        assert!(codes
            .iter()
            .all(|k| matches!(k, Kind::Symbol { code: 49, .. })));

        let logo = NvLogo::from_raster(2, &[0x1F; 32]).unwrap();
        let data = rp332::nv_logo_define(&[logo.clone(), logo]).unwrap();
        assert!(matches!(one(&data), Kind::DefineLogos { count: 2, .. }));
        assert!(matches!(
            one(&rp332::nv_logo_clear()),
            Kind::DefineLogos { count: 1, .. }
        ));
    }

    /// The frames of [`crate::rp332`], with the number of commands each has.
    fn configuration_frames() -> Vec<(usize, Vec<u8>)> {
        let base = rp332::BaseConfig {
            baud: 19200,
            cutter: true,
            buzzer: true,
            drawer: true,
            chars_per_line: 48,
            dark: false,
            code_page: 0,
            parity: 0,
            font: 0,
            auto_reprint: false,
            buzzer_after_print: false,
        };
        let [dhcp, address] =
            rp332::ethernet_static([31, 119, 1, 2], [255, 255, 0, 0], [31, 119, 0, 1]).unwrap();
        vec![
            (3, rp332::base_write(&base).unwrap()),
            (1, rp332::black_mark(true)),
            (1, rp332::black_mark_length(200).unwrap()),
            (1, rp332::black_mark_width(20).unwrap()),
            (1, rp332::black_mark_print_offset(-3).unwrap()),
            (1, rp332::black_mark_cut_offset(3).unwrap()),
            (2, rp332::paper_save(&PaperSave::default()).unwrap()),
            (1, rp332::print_width_mode(58).unwrap()),
            (1, rp332::alarm_beep(true)),
            (1, rp332::alarm_light(true)),
            (1, dhcp),
            (3, address),
            (1, rp332::ethernet_mac([2, 0, 0, 0, 0, 1]).unwrap()),
            (1, rp332::ethernet_duplex(Duplex::Auto)),
        ]
    }

    #[test]
    fn configuration_frames_are_recognised() {
        for (n, frame) in configuration_frames() {
            let got = kinds(&frame);
            assert_eq!(got.len(), n, "{frame:02X?} gives {got:?}");
            assert!(got.iter().all(|k| matches!(k, Kind::Setup(_))), "{got:?}");
        }
        assert!(matches!(
            one(&rp332::cutter_counter_query()),
            Kind::Query(_)
        ));
        assert_eq!(
            kinds(&[0x1F, 0x77, 0x01]),
            [Kind::Forbidden, Kind::Control(1)]
        );
    }

    /// Every command the generated driver files can send, taken from the
    /// output of `rongta_driver::generate_gpd`.
    #[test]
    fn driver_commands_are_known() {
        let mut stream = vec![0x1B, 0x40, 0x1D, 0x57, 0x40, 0x02];
        stream.extend([0x1B, 0x74, 0xFF, 0x1B, 0x4D, 0x01, 0x1C, 0x26, 0x1C, 0x2E]);
        stream.extend([0x1D, 0x4C, 0x10, 0x00, 0x1B, 0x61, 0x02, 0x1D, 0x42, 0x01]);
        stream.extend([0x1B, 0x63, 0x35, 0x01, 0x1B, 0x45, 0x01, 0x1B, 0x2D, 0x01]);
        stream.extend([0x1D, 0x76, 0x30, 0x00, 72, 0, 24, 0]);
        stream.extend([0x1B; 72 * 24]);
        stream.extend([0x1B, 0x4A, 0x58, 0x1D, 0x56, 0x01, 0x1D, 0x56, 0x00]);
        stream.extend([0x1B, 0x70, 0x00, 0x19, 0xFF, 0x1B, 0x42, 0x03, 0x78]);
        let got = kinds(&stream);
        assert_eq!(got.len(), 18);
        assert!(
            !got.iter().any(|k| matches!(
                k,
                Kind::Unknown | Kind::Truncated { .. } | Kind::Control(_) | Kind::Text(_)
            )),
            "{got:?}"
        );
    }

    #[test]
    fn common_commands_of_other_programs() {
        for (data, commands) in [
            (&b"\x1D(k\x03\x000AB"[..], 1),
            (b"\x1Dk\x0412345\0", 1),
            (b"\x1D(L\x02\x0002", 1),
            (b"\x1D8L\x02\0\0\x0002", 1),
            (b"\x1BD\x08\x10\0", 1),
            // 8 does not rise after 16, so it is a backspace again.
            (b"\x1BD\x08\x10\x08", 2),
            (b"\x1BZ\0L\x04\x02\0ab", 1),
            (b"\x1C2\x80\x80", 1),
            (b"\x10\x14\x08\x01\x03\x14\x01\x06\x02\x08", 1),
            (b"\x1DC;1;2;3;4;5;", 1),
            (b"\x1Cg1\0\0\0\0\0\x02\0ab", 1),
            (b"\x1B&\x03AB\x01abc\x00", 1),
            // From Rongta's manuals.
            (b"\x12T", 1),
            (b"\x1B9\x01", 1),
            (b"\x1BC\x02\x02\x01", 1),
            (b"\x1B=\x01", 1),
            (b"\x1Dx\x40", 1),
            (b"\x1DC2\x05\x00", 1),
        ] {
            let mut data = data.to_vec();
            if data.starts_with(b"\x1C2") {
                data.resize(76, 0);
            }
            let got = kinds(&data);
            assert_eq!(got.len(), commands, "{data:02X?} gives {got:?}");
            assert!(!got
                .iter()
                .any(|k| matches!(k, Kind::Unknown | Kind::Truncated { .. })));
        }
    }

    #[test]
    fn unknown_commands_do_not_hide_the_next_one() {
        // ESC with an unknown letter takes both bytes, the rest is text.
        assert_eq!(
            kinds(b"\x1B~ab\x1B@"),
            [Kind::Unknown, Kind::Text(b"ab"), Kind::Init]
        );
        // An introducer in front of a command takes only itself.
        assert_eq!(kinds(b"\x1B\x1B@"), [Kind::Unknown, Kind::Init]);
        assert_eq!(kinds(b"\x1D\x1F\x77"), [Kind::Unknown, Kind::Forbidden]);
        assert_eq!(kinds(b"\x1F\x1B@"), [Kind::Unknown, Kind::Init]);
        assert_eq!(kinds(b"\x1F\x1B\x1F\x77"), [Kind::Unknown, Kind::Forbidden]);
        // A barcode of the old form with a byte no barcode can hold.
        assert_eq!(kinds(b"\x1Dk\x04AB\x1B@")[0], Kind::Unknown);
        assert_eq!(kinds(b"\x1Dk\x04AB\x1B@").last(), Some(&Kind::Init));
    }

    #[test]
    fn every_cut_off_command_is_reported() {
        let mut commands: Vec<Vec<u8>> = configuration_frames()
            .into_iter()
            .filter(|(n, _)| *n == 1)
            .map(|(_, f)| f)
            .collect();
        commands.extend([
            b"\x1Dv0\0\x02\0\x02\0abcd".to_vec(),
            b"\x1B*\x21\x01\0abc".to_vec(),
            b"\x1Dk\x49\x04{B12".to_vec(),
            b"\x1Dk\x0212345\0".to_vec(),
            b"\x1BD\x01\x02\0".to_vec(),
            b"\x1Cq\x02\x01\0\x01\0abcdefgh\x01\0\x01\0abcdefgh".to_vec(),
            b"\x1D(k\x04\x001A2\0".to_vec(),
            b"\x10\x14\x08\x01\x03\x14\x01\x06\x02\x08".to_vec(),
            b"\x1BW\0\0\0\0\0\0\0\0".to_vec(),
            b"\x10\x04\x01".to_vec(),
            b"\x1DV\x42\0".to_vec(),
            b"\x12T".to_vec(),
            b"\x1BC\x02\x02\x01".to_vec(),
            b"\x1DC2\x05\0".to_vec(),
        ]);
        for full in commands {
            assert_eq!(complete_len(&full), full.len());
            for cut in 1..full.len() {
                let part = &full[..cut];
                let mut got = decode(part);
                let first = got.next().unwrap();
                let Kind::Truncated { missing } = first.kind else {
                    panic!("{part:02X?} gives {first:?}");
                };
                assert!(missing >= 1 && missing <= full.len() - cut, "{part:02X?}");
                assert_eq!((first.bytes, got.next()), (part, None));
                assert_eq!(complete_len(part), 0);
            }
        }
    }

    #[test]
    fn data_in_pieces_gives_the_same_commands() {
        let data = built(|p| {
            p.init().line("Hello").raster(3, 5, &[0x1B; 15]).unwrap();
            p.qr(b"abc", 4, QrErrorCorrection::Low).unwrap().feed(2);
            p.cut(CutMode::Partial);
        });
        let want: Vec<_> = decode(&data).map(|c| c.bytes.to_vec()).collect();
        for size in 1..data.len() {
            let mut got: Vec<Vec<u8>> = Vec::new();
            let mut buffer = Vec::new();
            for chunk in data.chunks(size) {
                buffer.extend_from_slice(chunk);
                let whole = complete_len(&buffer);
                got.extend(decode(&buffer[..whole]).map(|c| c.bytes.to_vec()));
                buffer.drain(..whole);
            }
            assert!(buffer.is_empty());
            // Only text can be split, and only into text.
            assert_eq!(got.concat(), data);
            assert!(got.len() >= want.len());
        }
    }

    #[test]
    fn listing_is_readable() {
        let data = built(|p| {
            p.init().align(Align::Center).text("Caf\u{e9}").feed(1);
            p.raster(1, 20, &[0; 20]).unwrap();
            p.feed_and_cut(CutMode::Partial, 0);
        });
        let lines: Vec<String> = decode(&data).map(|c| c.to_string()).collect();
        assert_eq!(
            lines,
            [
                "000000  ESC @                         reset all modes",
                "000002  ESC a 1                       align centre",
                "000005  \"Caf\\xc3\\xa9\"                 text, 5 bytes",
                "000010  LF                            print the line and feed",
                "000011  GS v 0 0 1 0 20 0 [20 bytes]  image, 8 x 20 dots",
                "000039  GS V 66 0                     feed to the cutter, partial cut",
            ]
        );
        let show = |data: &[u8]| decode(data).next().unwrap().to_string();
        assert!(show(b"\x12T").contains("DC2 T "));
        assert!(show(b"\x1F\x77").contains("US w") && show(b"\x1F\x77").contains("FORBIDDEN"));
        assert!(show(b"\x1Bt\x11").ends_with("code page WPC1253 (Greek, Windows)"));
        assert!(show(b"\x1Dv0\0\x02\0\x02\0a").contains("at least 3 more bytes missing"));
        assert!(show(b"\x10\x14\x02\x01\x08").contains("DLE DC4 2 1 8"));
        assert!(show(b"\x1D(k\x06\x001P0abc").ends_with("QR code: load \"abc\""));
    }

    /// The bytes of all commands joined are the input, whatever it is.
    fn check(data: &[u8]) {
        let mut at = 0;
        for c in decode(data) {
            assert_eq!(c.offset, at);
            assert!(!c.bytes.is_empty());
            assert!(
                c.bytes.ends_with(c.payload())
                    || matches!(c.kind, Kind::Barcode { .. } | Kind::TabStops(_))
            );
            assert!(!c.notation().is_empty() && !c.describe().is_empty());
            at += c.bytes.len();
            assert!(!matches!(c.kind, Kind::Truncated { .. }) || at == data.len());
        }
        assert_eq!(at, data.len());
    }

    #[test]
    fn random_input_never_panics_or_loses_bytes() {
        let mut rng = Rng::new(0x5EED_0001);
        for _ in 0..60_000 {
            check(&fuzz::escpos(&mut rng, 200));
        }
    }
}
