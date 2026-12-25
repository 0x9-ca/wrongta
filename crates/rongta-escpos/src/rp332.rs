//! Rongta configuration frames for the RP332.
//!
//! Rongta publishes no command bytes for these settings (the RP33X Series
//! User Manual V1.4 has none). The frames below are the ones Rongta's own
//! PrinterTool V2.63.0 sends from its POS setting dialog, read by static
//! disassembly (no Rongta code was run), and the handlers in V2.59.0, the
//! copy listed in `docs/reverse-engineering.md`, build the same bytes. That
//! shows what the tool sends, not what the RP332 does with it. Printer tests
//! showed the effect of [`paper_save`] and [`print_width_mode`] on paper. The
//! other frames of the setting dialog were not tried on an RP332, and whether
//! any change survives a power cycle is unknown. Callers must send each group
//! only on an explicit user action.
//!
//! `1F 77` is never built here and [`check_frame`] refuses it: Rongta uses
//! it both for Wi-Fi and for the "76 mm paper mode" of other models, so it
//! must never reach an RP332.
//!
//! Heat time (`1F 68`) and print speed (`1F 1B 1F 96`) exist only in code
//! the tool cannot reach, and they are not supported here. An RP332 test
//! confirmed that `1F 68 01 lo hi 1F 68 00 lo hi` writes the
//! printer's heat "ON" value (the self-test HEAT line went from ON-800 to 790
//! and back to 800, DOT and OFF unchanged), but heat 310 produced no visibly
//! lighter output, so the setting has no use here. The speed frame showed no change
//! at 120 mm/s.
//!
//! Nothing calls [`base_write`] (`1F 73`) because font, auto reprint and
//! buzzer after print cannot be read back. Density remains unsupported.

use crate::commands::EscPosError;

/// The `1F 77` prefix that must never be sent to an RP332.
pub const FORBIDDEN_PREFIX: [u8; 2] = [0x1F, 0x77];

/// Refuse a configuration frame that must never be sent to an RP332.
///
/// Checks the frame start only: `1F 77` inside a parameter (for example an
/// IP address 31.119.x.x) is data, not a command. Bytes that a person typed
/// or loaded from a file have no known frame start; use [`check_raw`] there.
pub fn check_frame(frame: &[u8]) -> Result<(), EscPosError> {
    if frame.starts_with(&FORBIDDEN_PREFIX) {
        return Err(EscPosError::Forbidden {
            what: "1F 77 (Wi-Fi / 76 mm paper mode) is never sent to an RP332",
        });
    }
    Ok(())
}

/// Refuse raw bytes from outside the program (typed hex, a file) that have
/// `1F 77` anywhere, not only at the start as [`check_frame`] does: it would
/// be a command after `ESC @` or a line feed as well.
///
/// The pair can also be harmless data inside an image or a barcode, which
/// this check cannot tell apart. A caller that lets the user send such data
/// anyway must ask explicitly. Never use it on frames built by this crate.
pub fn check_raw(data: &[u8]) -> Result<(), EscPosError> {
    if data.windows(FORBIDDEN_PREFIX.len()).any(|w| w == FORBIDDEN_PREFIX) {
        return Err(EscPosError::Forbidden {
            what: "the data contains 1F 77 (Wi-Fi / 76 mm paper mode), which must not reach an RP332",
        });
    }
    Ok(())
}

fn range(what: &'static str, value: i64, min: i64, max: i64) -> Result<(), EscPosError> {
    if value < min || value > max {
        return Err(EscPosError::OutOfRangeSigned {
            what,
            value,
            min,
            max,
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Base write (dialog 203): one frame with every field of the page
// ---------------------------------------------------------------------------

/// Serial baud rates of the base write, in the tool's index order.
pub const BASE_BAUD_RATES: [u32; 9] = [
    4800, 9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600,
];

/// Code page numbers the tool offers in the base write.
pub const BASE_CODE_PAGES: &[u8] = &[
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29,
    30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 249, 250, 251,
    252, 253, 254, 255,
];

/// Every field of Rongta's base write. The printer has no read-back for any
/// of them, so a caller must hold the last values it wrote (or values read
/// from the self-test page) and send all of them again to change one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseConfig {
    /// Serial speed in baud, one of [`BASE_BAUD_RATES`].
    pub baud: u32,
    /// Cutter enabled.
    pub cutter: bool,
    /// Buzzer enabled.
    pub buzzer: bool,
    /// Cash drawer enabled.
    pub drawer: bool,
    /// Characters per line, 48 or 42.
    pub chars_per_line: u8,
    /// Density: `false` Light, `true` Dark (the only two levels the tool offers).
    pub dark: bool,
    /// Code page number, one of [`BASE_CODE_PAGES`].
    pub code_page: u8,
    /// Serial parity: 0 none, 1 odd, 2 even.
    pub parity: u8,
    /// Font: 0 A, 1 B, 2 C.
    pub font: u8,
    /// Reprint the last receipt automatically.
    pub auto_reprint: bool,
    /// Beep after each print.
    pub buzzer_after_print: bool,
}

/// `1F 73 BD CT BZ DR CPL DEN CP PAR FNT 1F 72 AR 1F 74 BAP` (17 bytes).
///
/// Check boxes for cutter, buzzer and drawer are sent inverted (00 = on), as
/// the tool does. All fields go out together: a wrong baud or parity can
/// cut off a serial host, a wrong code page changes printed characters.
///
/// No setting, GUI control or command calls this encoder. Tests check
/// the exact bytes it produces.
pub fn base_write(c: &BaseConfig) -> Result<Vec<u8>, EscPosError> {
    let baud = BASE_BAUD_RATES
        .iter()
        .position(|&b| b == c.baud)
        .ok_or(EscPosError::OutOfRangeSigned {
            what: "baud rate",
            value: i64::from(c.baud),
            min: 4800,
            max: 921_600,
        })? as u8;
    let cpl = match c.chars_per_line {
        48 => 0,
        42 => 1,
        other => {
            return Err(EscPosError::OutOfRangeSigned {
                what: "characters per line (48 or 42)",
                value: i64::from(other),
                min: 42,
                max: 48,
            })
        }
    };
    if !BASE_CODE_PAGES.contains(&c.code_page) {
        return Err(EscPosError::OutOfRangeSigned {
            what: "base code page",
            value: i64::from(c.code_page),
            min: 0,
            max: 255,
        });
    }
    range("parity", i64::from(c.parity), 0, 2)?;
    range("font", i64::from(c.font), 0, 2)?;
    let inv = |on: bool| u8::from(!on);
    Ok(vec![
        0x1F,
        0x73,
        baud,
        inv(c.cutter),
        inv(c.buzzer),
        inv(c.drawer),
        cpl,
        u8::from(c.dark),
        c.code_page,
        c.parity,
        c.font,
        0x1F,
        0x72,
        u8::from(c.auto_reprint),
        0x1F,
        0x74,
        u8::from(c.buzzer_after_print),
    ])
}

// ---------------------------------------------------------------------------
// Black mark (dialog 206)
// ---------------------------------------------------------------------------

/// Largest length or width in mm (mm x 8 dots must fit 16 bits).
pub const BLACK_MARK_MAX_MM: u16 = 8191;
/// Largest offset magnitude in mm (mm x 8 dots must fit a signed 16-bit value).
pub const BLACK_MARK_MAX_OFFSET_MM: i16 = 4095;

/// `1F 1B 1F 80 04 05 06 44` (enable) or `... 66` (disable).
pub fn black_mark(enable: bool) -> Vec<u8> {
    vec![
        0x1F,
        0x1B,
        0x1F,
        0x80,
        0x04,
        0x05,
        0x06,
        if enable { 0x44 } else { 0x66 },
    ]
}

fn mark_size(code: u8, what: &'static str, mm: u16) -> Result<Vec<u8>, EscPosError> {
    range(what, i64::from(mm), 0, i64::from(BLACK_MARK_MAX_MM))?;
    let dots = mm * 8;
    Ok(vec![
        0x1F,
        0x1B,
        0x1F,
        code,
        0x04,
        0x05,
        0x06,
        (dots >> 8) as u8,
        (dots & 0xFF) as u8,
    ])
}

/// `1F 1B 1F 81 04 05 06 hi lo`, value mm x 8, high byte first.
pub fn black_mark_length(mm: u16) -> Result<Vec<u8>, EscPosError> {
    mark_size(0x81, "black mark length (mm)", mm)
}

/// `1F 1B 1F 82 04 05 06 hi lo`, value mm x 8, high byte first.
pub fn black_mark_width(mm: u16) -> Result<Vec<u8>, EscPosError> {
    mark_size(0x82, "black mark width (mm)", mm)
}

fn mark_offset(f: u8, what: &'static str, mm: i16) -> Result<Vec<u8>, EscPosError> {
    range(
        what,
        i64::from(mm),
        -i64::from(BLACK_MARK_MAX_OFFSET_MM),
        i64::from(BLACK_MARK_MAX_OFFSET_MM),
    )?;
    // Two's complement of mm x 8, as the tool's 0x10000 - abs(dots).
    let dots = (mm * 8) as u16;
    Ok(vec![
        0x1D,
        0x28,
        0x46,
        0x04,
        0x00,
        f,
        0x00,
        (dots >> 8) as u8,
        (dots & 0xFF) as u8,
    ])
}

/// `1D 28 46 04 00 01 00 hi lo`: print start after the mark, mm x 8, signed,
/// high byte first (the tool's order, not Epson's).
pub fn black_mark_print_offset(mm: i16) -> Result<Vec<u8>, EscPosError> {
    mark_offset(0x01, "print start after the mark (mm)", mm)
}

/// `1D 28 46 04 00 02 00 hi lo`: cut position after the mark.
pub fn black_mark_cut_offset(mm: i16) -> Result<Vec<u8>, EscPosError> {
    mark_offset(0x02, "cut position after the mark (mm)", mm)
}

// ---------------------------------------------------------------------------
// Paper save (dialog 229)
// ---------------------------------------------------------------------------

/// Paper save fields. Rates: 0 none, 1 25%, 2 50%, 3 75%.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PaperSave {
    pub top_blank: bool,
    pub bottom_blank: bool,
    pub line_interval_rate: u8,
    pub line_feed_rate: u8,
    pub barcode_height_rate: u8,
}

/// `1D 28 45 10 00 05 65 TOP 00 66 BOT 00 67 LI 00 68 LF 00 69 BC 00`
/// followed by `1D 28 45 04 00 02 4F 55 54` (GS ( E fn 2 "OUT"), one write.
///
/// Confirmed on the RP332: enabling all five options removed blank lines and
/// shortened the barcode even after ESC @. Disabling all five restored the original
/// output in the same job. Persistence across a power cycle is untested.
pub fn paper_save(p: &PaperSave) -> Result<Vec<u8>, EscPosError> {
    range("line interval cut rate", i64::from(p.line_interval_rate), 0, 3)?;
    range("line feed cut rate", i64::from(p.line_feed_rate), 0, 3)?;
    range("barcode height cut rate", i64::from(p.barcode_height_rate), 0, 3)?;
    Ok(vec![
        0x1D,
        0x28,
        0x45,
        0x10,
        0x00,
        0x05,
        0x65,
        u8::from(p.top_blank),
        0x00,
        0x66,
        u8::from(p.bottom_blank),
        0x00,
        0x67,
        p.line_interval_rate,
        0x00,
        0x68,
        p.line_feed_rate,
        0x00,
        0x69,
        p.barcode_height_rate,
        0x00,
        0x1D,
        0x28,
        0x45,
        0x04,
        0x00,
        0x02,
        0x4F,
        0x55,
        0x54,
    ])
}

// ---------------------------------------------------------------------------
// Other tab (dialog 227)
// ---------------------------------------------------------------------------

/// `1F 1B 1F A4 01 02 03 11 12 13 vv`: "80 print mode", 55 = 80 mm, 33 = 58 mm.
///
/// Confirmed on the RP332: 33 narrowed the print area to 58 mm even after
/// ESC @, and 55 restored the full width in the same job. Persistence across a
/// power cycle is untested.
pub fn print_width_mode(mm: u8) -> Result<Vec<u8>, EscPosError> {
    let v = match mm {
        80 => 0x55,
        58 => 0x33,
        other => {
            return Err(EscPosError::OutOfRangeSigned {
                what: "print width mode (80 or 58 mm)",
                value: i64::from(other),
                min: 58,
                max: 80,
            })
        }
    };
    Ok(vec![
        0x1F, 0x1B, 0x1F, 0xA4, 0x01, 0x02, 0x03, 0x11, 0x12, 0x13, v,
    ])
}

/// `1F 1B 1F 19 02 vv`: sound and light alarm, beep. The tool sends 01 for
/// the first entry of its list and 00 for the second. The entries' labels were
/// not read, so 01 = on is an assumption.
pub fn alarm_beep(on: bool) -> Vec<u8> {
    vec![0x1F, 0x1B, 0x1F, 0x19, 0x02, u8::from(on)]
}

/// `1F 1B 1F 19 03 vv`: sound and light alarm, light. See [`alarm_beep`] for
/// the meaning of the value.
pub fn alarm_light(on: bool) -> Vec<u8> {
    vec![0x1F, 0x1B, 0x1F, 0x19, 0x03, u8::from(on)]
}

/// `1F 1B 1F 19 00 02`: cutter count and mileage query (read only). The
/// layout of the reply is not known well enough to decode it.
pub fn cutter_counter_query() -> Vec<u8> {
    vec![0x1F, 0x1B, 0x1F, 0x19, 0x00, 0x02]
}

// ---------------------------------------------------------------------------
// Ethernet (dialog 204)
// ---------------------------------------------------------------------------

/// Duplex choices of the Ethernet page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplex {
    Auto,
    Full100,
    Half100,
    Full10,
    Half10,
}

/// `1F 62 44 vv`: DHCP off (00) or on (01).
pub fn ethernet_dhcp(on: bool) -> Vec<u8> {
    vec![0x1F, 0x62, 0x44, u8::from(on)]
}

fn check_ip(ip: [u8; 4]) -> Result<(), EscPosError> {
    // The tool's own check: first octet 1..223 and not 127.
    if ip[0] == 127 {
        return Err(EscPosError::Forbidden {
            what: "an IP address starting with 127 is a loopback address",
        });
    }
    range("IP address first octet", i64::from(ip[0]), 1, 223)
}

/// The tool's "Set": two writes, `1F 62 44 00` (DHCP off) and
/// `1F 69 a b c d 1F 25 00 m1 m2 m3 m4 1F 25 01 g1 g2 g3 g4`.
///
/// Stricter than the tool, which checks only the first octet of `ip`: the
/// printer cannot report its address, so values that can never work are
/// refused. Those are the network and broadcast address of the subnet, a mask
/// without room for a second device, and a gateway that no device can have
/// (0.0.0.0 stands for no gateway). A gateway outside the subnet is accepted:
/// it is of no use, but the printer still works inside its subnet.
pub fn ethernet_static(
    ip: [u8; 4],
    mask: [u8; 4],
    gateway: [u8; 4],
) -> Result<[Vec<u8>; 2], EscPosError> {
    check_ip(ip)?;
    // A subnet mask is a run of ones followed by zeros.
    let m = u32::from_be_bytes(mask);
    if m == 0 || m.leading_ones() + m.trailing_zeros() != 32 {
        return Err(EscPosError::Forbidden {
            what: "subnet mask is not a valid prefix mask",
        });
    }
    if m == u32::MAX {
        return Err(EscPosError::Forbidden {
            what: "subnet mask 255.255.255.255 leaves no address for another device",
        });
    }
    // A /31 has neither a network nor a broadcast address.
    let reserved = |a: u32| m.leading_ones() <= 30 && (a & !m == 0 || a & !m == !m);
    let (address, router) = (u32::from_be_bytes(ip), u32::from_be_bytes(gateway));
    if reserved(address) {
        return Err(EscPosError::Forbidden {
            what: "the IP address is the network or broadcast address of its subnet",
        });
    }
    let no_device = matches!(gateway[0], 0 | 127 | 224..)
        || (router & m == address & m && reserved(router));
    if gateway != [0; 4] && no_device {
        return Err(EscPosError::Forbidden {
            what: "the gateway is not a device address (use 0.0.0.0 for no gateway)",
        });
    }
    let mut second = vec![0x1F, 0x69];
    second.extend_from_slice(&ip);
    second.extend_from_slice(&[0x1F, 0x25, 0x00]);
    second.extend_from_slice(&mask);
    second.extend_from_slice(&[0x1F, 0x25, 0x01]);
    second.extend_from_slice(&gateway);
    Ok([ethernet_dhcp(false), second])
}

/// `1F 6D m1..m6`. Refuses all-zero, broadcast and multicast addresses.
pub fn ethernet_mac(mac: [u8; 6]) -> Result<Vec<u8>, EscPosError> {
    if mac == [0; 6] || mac == [0xFF; 6] || mac[0] & 1 != 0 {
        return Err(EscPosError::Forbidden {
            what: "MAC address is zero, broadcast or multicast",
        });
    }
    let mut out = vec![0x1F, 0x6D];
    out.extend_from_slice(&mac);
    Ok(out)
}

/// `1F 70 x y z`: Auto 00 00 00, 100M full 01 01 01, 100M half 01 01 00,
/// 10M full 01 00 01, 10M half 01 00 00.
pub fn ethernet_duplex(d: Duplex) -> Vec<u8> {
    let (x, y, z) = match d {
        Duplex::Auto => (0, 0, 0),
        Duplex::Full100 => (1, 1, 1),
        Duplex::Half100 => (1, 1, 0),
        Duplex::Full10 => (1, 0, 1),
        Duplex::Half10 => (1, 0, 0),
    };
    vec![0x1F, 0x70, x, y, z]
}

// ---------------------------------------------------------------------------
// An RP332 printed two images of different sizes stored together with FS q.
// ---------------------------------------------------------------------------

/// Rongta's tool accepts up to 64 logos.
pub const NV_LOGO_MAX_COUNT: usize = 64;
/// Rongta's manual allows 576 dots on 80 mm paper.
pub const NV_LOGO_MAX_WIDTH_UNITS: u16 = 72;
/// Rongta's RP80 command set allows 288 units of eight dots each.
pub const NV_LOGO_MAX_HEIGHT_UNITS: u16 = 288;
/// The RP33X manual specifies a BMP file under 64 KB for a single logo.
/// Since the RP332's storage capacity is unknown, Wrongta limits the combined
/// image data to 65,536 bytes, below the RP80 command set's 192 KB limit.
pub const NV_LOGO_MAX_DATA: usize = 65_536;

/// An NV image stores columns in order from left to right.
#[derive(Clone, Debug)]
pub struct NvLogo {
    x: u16,
    y: u16,
    data: Vec<u8>,
}

fn logo_size_error() -> EscPosError {
    EscPosError::Forbidden {
        what: "The logo command size exceeds the supported range.",
    }
}

fn check_logo_data(len: usize) -> Result<(), EscPosError> {
    if len > NV_LOGO_MAX_DATA {
        return Err(EscPosError::TooLong {
            what: "NV logo data",
            len,
            max: NV_LOGO_MAX_DATA,
        });
    }
    Ok(())
}

impl NvLogo {
    /// Convert raster rows with the leftmost dot in the high bit and pad the bottom with white.
    pub fn from_raster(width_bytes: u16, rows: &[u8]) -> Result<Self, EscPosError> {
        range(
            "NV logo width in bytes",
            width_bytes.into(),
            1,
            NV_LOGO_MAX_WIDTH_UNITS.into(),
        )?;
        let stride = usize::from(width_bytes);
        let height = rows.len().div_ceil(stride);
        let units = height.div_ceil(8);
        if !(1..=usize::from(NV_LOGO_MAX_HEIGHT_UNITS)).contains(&units) {
            return Err(EscPosError::OutOfRange {
                what: "NV logo height in units of eight dots",
                value: units,
                min: 1,
                max: NV_LOGO_MAX_HEIGHT_UNITS.into(),
            });
        }
        let expected = height.checked_mul(stride).ok_or_else(logo_size_error)?;
        if expected != rows.len() {
            return Err(EscPosError::LengthMismatch {
                what: "NV logo raster",
                expected,
                actual: rows.len(),
            });
        }
        let len = stride
            .checked_mul(8)
            .and_then(|dots| dots.checked_mul(units))
            .ok_or_else(logo_size_error)?;
        check_logo_data(len)?;
        let mut data = vec![0; len];
        for (row, pixels) in rows.chunks_exact(stride).enumerate() {
            for (column, bytes) in data.chunks_exact_mut(units).enumerate() {
                if pixels[column / 8] & (0x80 >> (column % 8)) != 0 {
                    bytes[row / 8] |= 0x80 >> (row % 8);
                }
            }
        }
        Ok(Self {
            x: width_bytes,
            y: u16::try_from(units).map_err(|_| logo_size_error())?,
            data,
        })
    }

    pub fn width_dots(&self) -> u16 {
        self.x * 8
    }
    /// The height includes any white padding.
    pub fn height_dots(&self) -> u16 {
        self.y * 8
    }
    pub fn data_len(&self) -> usize {
        self.data.len()
    }
}

/// Build one complete FS q command that replaces every stored logo.
pub fn nv_logo_define(logos: &[NvLogo]) -> Result<Vec<u8>, EscPosError> {
    if !(1..=NV_LOGO_MAX_COUNT).contains(&logos.len()) {
        return Err(EscPosError::OutOfRange {
            what: "NV logo count",
            value: logos.len(),
            min: 1,
            max: NV_LOGO_MAX_COUNT,
        });
    }
    let count = u8::try_from(logos.len()).map_err(|_| logo_size_error())?;
    // The raster constructor establishes the dimensions and data length of each image.
    let mut total = 0usize;
    for logo in logos {
        total = total
            .checked_add(logo.data_len())
            .ok_or_else(logo_size_error)?;
        check_logo_data(total)?;
    }
    let size = logos
        .len()
        .checked_mul(4)
        .and_then(|n| n.checked_add(3))
        .and_then(|n| n.checked_add(total))
        .ok_or_else(logo_size_error)?;
    let mut command = Vec::with_capacity(size);
    command.extend_from_slice(&[crate::FS, b'q', count]);
    for logo in logos {
        command.extend_from_slice(&logo.x.to_le_bytes());
        command.extend_from_slice(&logo.y.to_le_bytes());
        command.extend_from_slice(&logo.data);
    }
    Ok(command)
}

/// The clear command replaces all images in NV memory with one blank 8x8 image.
/// After this command, "Print stored logo" printed no logo on an RP332.
pub fn nv_logo_clear() -> Vec<u8> {
    vec![
        0x1C, 0x71, 0x01, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> BaseConfig {
        BaseConfig {
            baud: 19200,
            cutter: true,
            buzzer: false,
            drawer: true,
            chars_per_line: 48,
            dark: true,
            code_page: 16,
            parity: 0,
            font: 0,
            auto_reprint: false,
            buzzer_after_print: true,
        }
    }

    #[test]
    fn base_write_exact_bytes() {
        assert_eq!(
            base_write(&base()).unwrap(),
            [
                0x1F, 0x73, 0x02, 0x00, 0x01, 0x00, 0x00, 0x01, 0x10, 0x00, 0x00, 0x1F, 0x72,
                0x00, 0x1F, 0x74, 0x01
            ]
        );
        let c = BaseConfig {
            baud: 921_600,
            cutter: false,
            buzzer: true,
            drawer: false,
            chars_per_line: 42,
            dark: false,
            code_page: 255,
            parity: 2,
            font: 2,
            auto_reprint: true,
            buzzer_after_print: false,
        };
        assert_eq!(
            base_write(&c).unwrap(),
            [
                0x1F, 0x73, 0x08, 0x01, 0x00, 0x01, 0x01, 0x00, 0xFF, 0x02, 0x02, 0x1F, 0x72,
                0x01, 0x1F, 0x74, 0x00
            ]
        );
    }

    #[test]
    fn base_write_refuses_values_the_tool_cannot_send() {
        for bad in [
            BaseConfig { baud: 115_201, ..base() },
            BaseConfig { baud: 0, ..base() },
            BaseConfig { chars_per_line: 32, ..base() },
            BaseConfig { code_page: 11, ..base() },
            BaseConfig { code_page: 248, ..base() },
            BaseConfig { parity: 3, ..base() },
            BaseConfig { font: 3, ..base() },
        ] {
            assert!(base_write(&bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn black_mark_exact_bytes() {
        assert_eq!(black_mark(true), [0x1F, 0x1B, 0x1F, 0x80, 0x04, 0x05, 0x06, 0x44]);
        assert_eq!(black_mark(false), [0x1F, 0x1B, 0x1F, 0x80, 0x04, 0x05, 0x06, 0x66]);
        // 200 mm = 1600 dots = 0x0640, high byte first.
        assert_eq!(
            black_mark_length(200).unwrap(),
            [0x1F, 0x1B, 0x1F, 0x81, 0x04, 0x05, 0x06, 0x06, 0x40]
        );
        assert_eq!(
            black_mark_width(20).unwrap(),
            [0x1F, 0x1B, 0x1F, 0x82, 0x04, 0x05, 0x06, 0x00, 0xA0]
        );
        assert_eq!(
            black_mark_length(8191).unwrap(),
            [0x1F, 0x1B, 0x1F, 0x81, 0x04, 0x05, 0x06, 0xFF, 0xF8]
        );
        assert!(black_mark_length(8192).is_err());
        assert!(black_mark_width(u16::MAX).is_err());
    }

    #[test]
    fn black_mark_offsets_are_signed_high_byte_first() {
        assert_eq!(
            black_mark_print_offset(10).unwrap(),
            [0x1D, 0x28, 0x46, 0x04, 0x00, 0x01, 0x00, 0x00, 0x50]
        );
        // -10 mm = -80 dots = 0x10000 - 80 = 0xFFB0.
        assert_eq!(
            black_mark_cut_offset(-10).unwrap(),
            [0x1D, 0x28, 0x46, 0x04, 0x00, 0x02, 0x00, 0xFF, 0xB0]
        );
        assert_eq!(
            black_mark_cut_offset(-4095).unwrap(),
            [0x1D, 0x28, 0x46, 0x04, 0x00, 0x02, 0x00, 0x80, 0x08]
        );
        assert!(black_mark_print_offset(4096).is_err());
        assert!(black_mark_cut_offset(-4096).is_err());
        assert!(black_mark_cut_offset(i16::MIN).is_err());
    }

    #[test]
    fn paper_save_exact_bytes() {
        assert_eq!(
            paper_save(&PaperSave::default()).unwrap(),
            [
                0x1D, 0x28, 0x45, 0x10, 0x00, 0x05, 0x65, 0x00, 0x00, 0x66, 0x00, 0x00, 0x67,
                0x00, 0x00, 0x68, 0x00, 0x00, 0x69, 0x00, 0x00, 0x1D, 0x28, 0x45, 0x04, 0x00,
                0x02, 0x4F, 0x55, 0x54
            ]
        );
        let p = PaperSave {
            top_blank: true,
            bottom_blank: false,
            line_interval_rate: 1,
            line_feed_rate: 2,
            barcode_height_rate: 3,
        };
        let b = paper_save(&p).unwrap();
        assert_eq!(&b[6..21], &[0x65, 1, 0, 0x66, 0, 0, 0x67, 1, 0, 0x68, 2, 0, 0x69, 3, 0]);
        for bad in [
            PaperSave { line_interval_rate: 4, ..p },
            PaperSave { line_feed_rate: 4, ..p },
            PaperSave { barcode_height_rate: 255, ..p },
        ] {
            assert!(paper_save(&bad).is_err());
        }
    }

    #[test]
    fn other_tab_exact_bytes() {
        assert_eq!(
            print_width_mode(80).unwrap(),
            [0x1F, 0x1B, 0x1F, 0xA4, 0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x55]
        );
        assert_eq!(
            print_width_mode(58).unwrap(),
            [0x1F, 0x1B, 0x1F, 0xA4, 0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x33]
        );
        for bad in [0u8, 76, 81, 255] {
            assert!(print_width_mode(bad).is_err());
        }
        assert_eq!(alarm_beep(true), [0x1F, 0x1B, 0x1F, 0x19, 0x02, 0x01]);
        assert_eq!(alarm_beep(false), [0x1F, 0x1B, 0x1F, 0x19, 0x02, 0x00]);
        assert_eq!(alarm_light(true), [0x1F, 0x1B, 0x1F, 0x19, 0x03, 0x01]);
        assert_eq!(cutter_counter_query(), [0x1F, 0x1B, 0x1F, 0x19, 0x00, 0x02]);
    }

    #[test]
    fn ethernet_exact_bytes() {
        assert_eq!(ethernet_dhcp(true), [0x1F, 0x62, 0x44, 0x01]);
        let [a, b] = ethernet_static([192, 168, 1, 87], [255, 255, 255, 0], [192, 168, 1, 1]).unwrap();
        assert_eq!(a, [0x1F, 0x62, 0x44, 0x00]);
        assert_eq!(
            b,
            [
                0x1F, 0x69, 192, 168, 1, 87, 0x1F, 0x25, 0x00, 255, 255, 255, 0, 0x1F, 0x25, 0x01,
                192, 168, 1, 1
            ]
        );
        assert!(ethernet_static([127, 0, 0, 1], [255, 0, 0, 0], [127, 0, 0, 1]).is_err());
        assert!(ethernet_static([0, 1, 2, 3], [255, 0, 0, 0], [0, 1, 2, 3]).is_err());
        assert!(ethernet_static([224, 0, 0, 1], [255, 0, 0, 0], [224, 0, 0, 1]).is_err());
        assert!(ethernet_static([10, 0, 0, 5], [255, 0, 255, 0], [10, 0, 0, 1]).is_err());
        assert!(ethernet_static([10, 0, 0, 5], [0, 0, 0, 0], [10, 0, 0, 1]).is_err());
        assert_eq!(
            ethernet_mac([0x00, 0x11, 0x22, 0x33, 0x44, 0x55]).unwrap(),
            [0x1F, 0x6D, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55]
        );
        assert!(ethernet_mac([0; 6]).is_err());
        assert!(ethernet_mac([0xFF; 6]).is_err());
        assert!(ethernet_mac([0x01, 0, 0x5E, 0, 0, 1]).is_err());
        assert_eq!(ethernet_duplex(Duplex::Auto), [0x1F, 0x70, 0, 0, 0]);
        assert_eq!(ethernet_duplex(Duplex::Full100), [0x1F, 0x70, 1, 1, 1]);
        assert_eq!(ethernet_duplex(Duplex::Half100), [0x1F, 0x70, 1, 1, 0]);
        assert_eq!(ethernet_duplex(Duplex::Full10), [0x1F, 0x70, 1, 0, 1]);
        assert_eq!(ethernet_duplex(Duplex::Half10), [0x1F, 0x70, 1, 0, 0]);
    }

    #[test]
    fn ethernet_static_refuses_addresses_that_cannot_work() {
        let mask = [255, 255, 255, 0];
        let gateway = [192, 168, 1, 1];
        for (ip, mask, gateway) in [
            ([192, 168, 1, 0], mask, gateway),
            ([192, 168, 1, 255], mask, gateway),
            ([192, 168, 1, 5], [255; 4], gateway),
            ([192, 168, 1, 4], [255, 255, 255, 252], [192, 168, 1, 5]),
            ([192, 168, 1, 5], mask, [127, 0, 0, 1]),
            ([192, 168, 1, 5], mask, [255; 4]),
            ([192, 168, 1, 5], mask, [224, 0, 0, 1]),
            ([192, 168, 1, 5], mask, [0, 0, 0, 1]),
            // The broadcast and network address of the printer's own subnet.
            ([192, 168, 1, 5], mask, [192, 168, 1, 255]),
            ([192, 168, 1, 5], mask, [192, 168, 1, 0]),
        ] {
            assert!(ethernet_static(ip, mask, gateway).is_err(), "{ip:?} {mask:?} {gateway:?}");
        }
        for (ip, mask, gateway) in [
            ([192, 168, 1, 5], mask, [0; 4]),
            // Of no use, but the printer works inside its subnet.
            ([192, 168, 1, 5], mask, [10, 0, 0, 1]),
            // The mask of another subnet is not known.
            ([192, 168, 1, 5], mask, [10, 0, 0, 255]),
            // .0 and .255 are ordinary addresses in a larger subnet.
            ([10, 0, 1, 0], [255, 255, 0, 0], [10, 0, 0, 1]),
            ([10, 0, 1, 255], [255, 255, 0, 0], [10, 0, 0, 1]),
            ([10, 0, 0, 0], [255, 255, 255, 254], [10, 0, 0, 1]),
        ] {
            assert!(ethernet_static(ip, mask, gateway).is_ok(), "{ip:?} {mask:?} {gateway:?}");
        }
        let message = |ip| ethernet_static(ip, mask, gateway).unwrap_err().to_string();
        assert_eq!(
            message([127, 0, 0, 1]),
            "refused: an IP address starting with 127 is a loopback address"
        );
        assert_eq!(message([224, 0, 0, 1]), "IP address first octet 224 is outside 1..=223");
    }

    #[test]
    fn nv_logo_corners() {
        for (index, bit, offset) in [(0, 0x80, 7), (31, 1, 38)] {
            let mut rows = [0; 32];
            rows[index] = bit;
            let logo = NvLogo::from_raster(2, &rows).unwrap();
            let mut expected = vec![0x1c, 0x71, 1, 2, 0, 2, 0];
            expected.resize(39, 0);
            expected[offset] = bit;
            assert_eq!(nv_logo_define(&[logo]).unwrap(), expected);
        }
    }

    #[test]
    fn nv_logo_mixed_sizes_and_padding() {
        let small = NvLogo::from_raster(1, &[0x40, 0x80]).unwrap();
        let mut rows = [0; 18];
        rows[17] = 1;
        let large = NvLogo::from_raster(2, &rows).unwrap();
        assert_eq!(
            (large.width_dots(), large.height_dots(), large.data_len()),
            (16, 16, 32)
        );
        let mut expected = vec![
            0x1c, 0x71, 2, 1, 0, 1, 0, 0x40, 0x80, 0, 0, 0, 0, 0, 0, 2, 0, 2, 0,
        ];
        expected.extend([0; 31]);
        expected.push(0x80);
        assert_eq!(nv_logo_define(&[small, large]).unwrap(), expected);
    }

    #[test]
    fn nv_logo_limits() {
        assert!(NvLogo::from_raster(0, &[0]).is_err());
        assert!(NvLogo::from_raster(1, &[]).is_err());
        assert!(NvLogo::from_raster(2, &[0; 3]).is_err());
        assert_eq!(NvLogo::from_raster(72, &[0; 72]).unwrap().width_dots(), 576);
        assert!(NvLogo::from_raster(73, &[0; 73]).is_err());
        let tall = NvLogo::from_raster(1, &[0; 2304]).unwrap();
        assert_eq!(&nv_logo_define(&[tall]).unwrap()[3..7], &[1, 0, 32, 1]);
        assert!(NvLogo::from_raster(1, &[0; 2305]).is_err());
        assert!(nv_logo_define(&[]).is_err());
        let tiny = NvLogo::from_raster(1, &[0]).unwrap();
        let logos = vec![tiny.clone(); 65];
        assert_eq!(nv_logo_define(&logos[..64]).unwrap()[2], 64);
        assert!(nv_logo_define(&logos).is_err());
        assert!(check_logo_data(65_537).is_err());
        let full = NvLogo::from_raster(32, &vec![0; 65_536]).unwrap();
        assert_eq!(
            nv_logo_define(std::slice::from_ref(&full)).unwrap().len(),
            65_543
        );
        assert!(nv_logo_define(&[full, tiny]).is_err());
        assert!(NvLogo::from_raster(32, &vec![0; 65_568]).is_err());
    }

    #[test]
    fn nv_logo_clear_exact_bytes() {
        assert_eq!(
            nv_logo_clear(),
            [0x1C, 0x71, 0x01, 0x01, 0x00, 0x01, 0x00, 0, 0, 0, 0, 0, 0, 0, 0]
        );
    }

    #[test]
    fn no_builder_starts_with_1f_77_and_the_guard_refuses_it() {
        let mut frames = vec![
            base_write(&base()).unwrap(),
            black_mark(true),
            black_mark(false),
            black_mark_length(10).unwrap(),
            black_mark_width(10).unwrap(),
            black_mark_print_offset(-3).unwrap(),
            black_mark_cut_offset(3).unwrap(),
            paper_save(&PaperSave::default()).unwrap(),
            print_width_mode(80).unwrap(),
            print_width_mode(58).unwrap(),
            alarm_beep(true),
            alarm_light(false),
            cutter_counter_query(),
            ethernet_dhcp(true),
            ethernet_mac([2, 0, 0, 0, 0, 1]).unwrap(),
            ethernet_duplex(Duplex::Auto),
            nv_logo_clear(),
        ];
        // An IP address starting 31.119 carries 1F 77 as data, not as a command.
        frames.extend(ethernet_static([31, 119, 0, 5], [255, 255, 0, 0], [31, 119, 0, 1]).unwrap());
        for f in &frames {
            assert!(!f.starts_with(&FORBIDDEN_PREFIX), "{f:02X?}");
            check_frame(f).unwrap();
        }
        assert!(check_frame(&[0x1F, 0x77, 0x00]).is_err());
        assert!(check_frame(&[0x1F, 0x77]).is_err());
        check_frame(&[0x1F]).unwrap();
        check_frame(&[]).unwrap();
        // Raw bytes from the user are searched as a whole.
        for bad in [&[0x1B, 0x40, 0x1F, 0x77, 0x00][..], &[0x0A, 0x1F, 0x77], &[0x1F, 0x77]] {
            assert!(check_raw(bad).is_err(), "{bad:02X?}");
        }
        for good in [&[][..], &[0x1F], &[0x77, 0x1F], &[0x1F, 0x00, 0x77]] {
            check_raw(good).unwrap();
        }
    }
}
