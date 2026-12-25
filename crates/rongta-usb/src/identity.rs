//! Stable identity for USB receipt printers.
//!
//! The original driver identified a printer by its USB VID/PID pair and then
//! always opened the *first* matching device. Two identical printers were
//! therefore indistinguishable. Here every device gets a stable identity:
//!
//! 1. The serial number from the IEEE-1284 device ID string (`SN:`), when the
//!    firmware exposes one. This survives re-plugging into another USB port.
//! 2. Otherwise the USB instance path. For a device without a USB
//!    serial-number descriptor Windows derives it from the location
//!    (`5&2a5d1e1&0&2`): unique per USB port, and it changes when the device
//!    moves. For a device with one, Windows uses that USB serial instead,
//!    which follows the device across ports and can collide between clones
//!    that share it (Windows behaviour, not verified with these printers).
//!
//! The identity is also embedded in the port name so every printer gets its
//! own port and its own open handle.
//!
//! # Sanitized form
//!
//! Identity values come from the device (serial) or from Windows (instance
//! path) and end up in port names and registry key names. Every value is
//! therefore stored in a *sanitized form*:
//!
//! * A value made only of `[A-Za-z0-9-_.&]` and at most `max` characters long
//!   is kept unchanged.
//! * Anything else has every other character replaced by `_`, is truncated,
//!   and gets `~` plus a 16-digit hash of the original value appended.
//! * A value that already has that sanitized shape (`<token chars>~<16
//!   lowercase hex>`) is kept unchanged, so the mapping is idempotent.
//!
//! The mapping is therefore *not* strictly injective: a raw value that is
//! literally the sanitized form of another value (`A_~<hash of "A:">`) maps
//! to the same token as that value. Different raw values without `~` never
//! collide unless their hashes do. A collision between connected devices is
//! caught by the conflict checks of `crate::enumerate`, which then address
//! both by USB instance.
//!
//! Identities are compared exactly (case-sensitively) on that form.

use std::fmt;
use std::str::FromStr;

/// Prefix used by the original port monitor ("RongtaUSB PORT:").
///
/// We keep the prefix so existing queues keep a familiar port name, but the
/// suffix is now the stable device identity instead of an enumeration index.
pub const PORT_PREFIX: &str = "RongtaUSB PORT:";

/// Longest sanitized serial number, including a hash suffix.
pub const MAX_SERIAL_TOKEN_LEN: usize = 64;

/// Longest sanitized instance path, including a hash suffix.
pub const MAX_INSTANCE_TOKEN_LEN: usize = 128;

/// Longest value kept for one IEEE-1284 field (characters).
pub const MAX_1284_FIELD_LEN: usize = 256;

/// `~` plus 16 hex digits.
const HASH_SUFFIX_LEN: usize = 17;

/// Parsed IEEE-1284 device identification string.
///
/// Every value has control characters (including NUL) removed, other hidden
/// characters ([`is_hidden_char`]) replaced by U+FFFD, surrounding whitespace
/// trimmed and is limited to [`MAX_1284_FIELD_LEN`] characters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ieee1284Id {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub command_set: Option<String>,
    pub class: Option<String>,
    pub description: Option<String>,
    pub serial: Option<String>,
    /// Any remaining key/value pairs, in order of appearance.
    pub extra: Vec<(String, String)>,
}

impl Ieee1284Id {
    /// Parse a 1284 ID string such as `MFG:Rongta;MDL:RP80;CMD:ESC/POS;SN:42;`.
    ///
    /// Keys are case-insensitive, accept the long IEEE 1284 spellings
    /// (`MANUFACTURER`, `MODEL`, ...) and may repeat; the last value that is
    /// not empty wins, so an unused second spelling (`SN:42;SERN:;`) does
    /// not erase the first. (How Windows' own parsers treat repeated keys
    /// has not been checked.) Values are taken literally:
    /// IEEE 1284 defines no hex encoding of values, so none is applied.
    pub fn parse(raw: &str) -> Self {
        let mut id = Ieee1284Id::default();
        for field in raw.split(';') {
            let Some((key, value)) = field.split_once(':') else {
                continue;
            };
            let key = clean_field(key);
            if key.is_empty() {
                continue;
            }
            let value = clean_field(value);
            let slot = match key.to_ascii_uppercase().as_str() {
                "MFG" | "MANUFACTURER" => &mut id.manufacturer,
                "MDL" | "MODEL" => &mut id.model,
                "CMD" | "COMMAND SET" => &mut id.command_set,
                "CLS" | "CLASS" => &mut id.class,
                "DES" | "DESCRIPTION" => &mut id.description,
                "SN" | "SERN" | "SERIALNUMBER" | "SERIAL NUMBER" => &mut id.serial,
                _ => {
                    id.extra.push((key, value));
                    continue;
                }
            };
            if slot.is_none() || !value.is_empty() {
                *slot = Some(value);
            }
        }
        id
    }

    /// Parse the raw output buffer of `IOCTL_USBPRINT_GET_1284_ID`.
    ///
    /// usbprint.sys returns the USB printer-class `GET_DEVICE_ID` response:
    /// a 2-byte big-endian length followed by the ID string. IEEE 1284 says
    /// the length includes the two length bytes; some firmware counts only
    /// the string. Both are accepted: the declared length is counted from
    /// after the prefix and clamped to the bytes actually returned. With the
    /// IEEE 1284 convention this can take up to 2 bytes past the ID's end
    /// when more bytes were returned; NULs and control characters there are
    /// stripped, but other bytes can reach the last field.
    ///
    /// Like CUPS (which swaps when the length exceeds its buffer or is below
    /// 14), a big-endian length that exceeds the whole response or is below
    /// 14 is re-read as little-endian, because some firmware sends it that
    /// way. The little-endian length counts only when it is at least 14 and
    /// fits the response, so a short but correct ID still works. Only when
    /// neither reading fits and the buffer starts like `KEY:` is the
    /// response taken to have no length prefix at all.
    ///
    /// Returns `None` when the buffer is too short or holds no 1284 field,
    /// so junk never counts as an answer. A response that is shorter than its
    /// length says is still parsed, because some firmware may always declare
    /// too much.
    pub fn from_device_response(buf: &[u8]) -> Option<Self> {
        let [_, _, rest @ ..] = buf else {
            return None;
        };
        let body = match declared_len(buf) {
            Some(n) => &rest[..n.min(rest.len())],
            None if starts_with_key(buf) => buf,
            None => rest,
        };
        let id = Self::parse(&decode_text(body));
        (id != Self::default()).then_some(id)
    }

    /// Serial number, trimmed and with empty values dropped.
    pub fn serial(&self) -> Option<&str> {
        self.serial
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// The length a response declares in its 2-byte prefix, when one of the
/// two byte orders gives a length that fits the response.
pub(crate) fn declared_len(buf: &[u8]) -> Option<usize> {
    /// Shortest plausible ID string, the bound CUPS uses.
    const MIN_ID_LEN: usize = 14;
    let [b0, b1, ..] = buf else {
        return None;
    };
    let big = usize::from(u16::from_be_bytes([*b0, *b1]));
    let little = usize::from(u16::from_le_bytes([*b0, *b1]));
    let plausible = |n: usize| (MIN_ID_LEN..=buf.len()).contains(&n);
    if plausible(big) {
        Some(big)
    } else if plausible(little) {
        Some(little)
    } else {
        // A short ID, or one whose response was cut.
        (big <= buf.len()).then_some(big)
    }
}

/// The text of an ID string. Bytes of an ID that is not UTF-8 (GBK or
/// Latin-1 firmware) map one to one to private use characters, so two serial
/// numbers that differ in such bytes stay different. Replacing them all with
/// U+FFFD would give both printers one identity.
fn decode_text(body: &[u8]) -> String {
    match std::str::from_utf8(body) {
        Ok(text) => text.to_string(),
        Err(_) => body
            .iter()
            .map(|&b| match b {
                0..=0x7F => char::from(b),
                _ => char::from_u32(0xE000 + u32::from(b)).unwrap_or(char::REPLACEMENT_CHARACTER),
            })
            .collect(),
    }
}

/// True when `buf` starts with a 1284 key and its colon (`MFG:`,
/// `COMMAND SET:`), i.e. it is an ID string without a length prefix.
pub(crate) fn starts_with_key(buf: &[u8]) -> bool {
    const MAX_KEY_LEN: usize = 32;
    buf.iter()
        .take(MAX_KEY_LEN + 1)
        .position(|&b| b == b':')
        .is_some_and(|colon| {
            colon > 0
                && buf[..colon]
                    .iter()
                    .all(|&b| b.is_ascii_alphanumeric() || b == b' ')
        })
}

/// True for characters that change how the text around them is shown and
/// are invisible themselves: control characters, zero-width characters,
/// line and paragraph separators and the controls for right-to-left text.
/// Text from a device or the registry must not be shown with them, because
/// it could reorder or split the line it is printed in.
pub fn is_hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
        )
}

/// Remove control characters, make other hidden characters visible as
/// U+FFFD, trim and bound one key or value. U+FFFD keeps two serial numbers
/// that differ only in a hidden character different, also on the screen.
pub(crate) fn clean_field(value: &str) -> String {
    let cleaned: String = value
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match is_hidden_char(c) {
            true => char::REPLACEMENT_CHARACTER,
            false => c,
        })
        .collect();
    cleaned.trim().chars().take(MAX_1284_FIELD_LEN).collect()
}

/// Stable identity of one physical USB printer.
///
/// Values built with [`DeviceId::serial`], [`DeviceId::instance`],
/// [`DeviceId::from_parts`] or parsed with [`FromStr`] are always in the
/// sanitized form described in the module documentation, so they can be
/// compared with `==`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceId {
    /// Serial number reported by the printer firmware (sanitized form).
    Serial(String),
    /// USB instance path, used when no unique serial number is available
    /// (sanitized form).
    Instance(String),
}

impl DeviceId {
    /// Serial identity for a raw serial number.
    pub fn serial(raw: &str) -> Self {
        DeviceId::Serial(sanitize_component(raw.trim(), MAX_SERIAL_TOKEN_LEN))
    }

    /// Instance identity for a raw USB instance path.
    pub fn instance(raw: &str) -> Self {
        DeviceId::Instance(sanitize_component(raw, MAX_INSTANCE_TOKEN_LEN))
    }

    /// Serial identity when a non-empty serial exists, else instance identity.
    pub fn from_parts(serial: Option<&str>, instance: &str) -> Self {
        match serial.map(str::trim).filter(|s| !s.is_empty()) {
            Some(serial) => DeviceId::serial(serial),
            None => DeviceId::instance(instance),
        }
    }

    /// This identity in sanitized form (a no-op for values built by the
    /// constructors; normalizes values built from the variants directly).
    pub fn normalized(&self) -> Self {
        match self {
            DeviceId::Serial(s) => DeviceId::serial(s),
            DeviceId::Instance(s) => DeviceId::instance(s),
        }
    }

    /// Short, filesystem- and registry-safe token used in port names.
    ///
    /// Never contains a backslash, comma, colon, whitespace or control
    /// character and is at most `3 + MAX_INSTANCE_TOKEN_LEN` characters.
    pub fn token(&self) -> String {
        match self.normalized() {
            DeviceId::Serial(s) => format!("SN-{s}"),
            DeviceId::Instance(s) => format!("ID-{s}"),
        }
    }

    /// Port name for this device, e.g. `RongtaUSB PORT:SN-12345678`.
    pub fn port_name(&self) -> String {
        format!("{PORT_PREFIX}{}", self.token())
    }
}

impl fmt::Display for DeviceId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeviceId::Serial(s) => write!(f, "serial:{s}"),
            DeviceId::Instance(s) => write!(f, "instance:{s}"),
        }
    }
}

/// Error returned when a string is not a `serial:` / `instance:` identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseDeviceIdError;

impl fmt::Display for ParseDeviceIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("device identity must start with `serial:` or `instance:` and not be empty")
    }
}

impl std::error::Error for ParseDeviceIdError {}

impl FromStr for DeviceId {
    type Err = ParseDeviceIdError;

    /// Parse the [`Display`](fmt::Display) form (`serial:<s>` or
    /// `instance:<s>`), normalizing the value to the sanitized form.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if let Some(rest) = s.strip_prefix("serial:") {
            if !rest.trim().is_empty() {
                return Ok(DeviceId::serial(rest));
            }
        } else if let Some(rest) = s.strip_prefix("instance:") {
            if !rest.is_empty() {
                return Ok(DeviceId::instance(rest));
            }
        }
        Err(ParseDeviceIdError)
    }
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '&')
}

/// True when `value` already is a sanitized component of at most `max`
/// characters: either plain token characters, or token characters followed
/// by `~` and 16 lowercase hex digits.
fn is_sanitized(value: &str, max: usize) -> bool {
    if value.is_empty() || value.len() > max {
        return false;
    }
    if value.chars().all(is_token_char) {
        return true;
    }
    match value.rsplit_once('~') {
        Some((body, hash)) => {
            body.chars().all(is_token_char)
                && hash.len() == HASH_SUFFIX_LEN - 1
                && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        None => false,
    }
}

/// Map an arbitrary value to its sanitized form (see module docs).
///
/// Idempotent: a sanitized value is returned unchanged.
pub(crate) fn sanitize_component(raw: &str, max: usize) -> String {
    debug_assert!(max > HASH_SUFFIX_LEN);
    if is_sanitized(raw, max) {
        return raw.to_string();
    }
    let body: String = raw
        .chars()
        .map(|c| if is_token_char(c) { c } else { '_' })
        .take(max - HASH_SUFFIX_LEN)
        .collect();
    format!("{body}~{:016x}", fnv1a64(raw.as_bytes()))
}

/// Token mapping used by the tagged v0.2.0 release and earlier (current
/// builds still report version 0.2.0): every character outside
/// `[A-Za-z0-9-_.]` became `_`, without a length bound or hash. Several
/// values can map to one token (`5&2&0` and `5_2_0`), so this is only used to
/// recognize ports and files that those versions created.
pub fn legacy_token(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Port name that the tagged v0.2.0 release and earlier gave a device
/// identified by its USB instance path (`RongtaUSB PORT:ID-5_2a5d1e1_0_2`). Those versions never
/// obtained serial numbers, so every port they created has this form.
pub fn legacy_instance_port_name(instance: &str) -> String {
    format!("{PORT_PREFIX}ID-{}", legacy_token(instance))
}

/// 64-bit FNV-1a. Stable across Rust versions and platforms, unlike
/// `DefaultHasher`, which matters because the result is persisted in port
/// names and lock names.
pub(crate) fn fnv1a64(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    bytes
        .iter()
        .fold(OFFSET, |h, &b| (h ^ u64::from(b)).wrapping_mul(PRIME))
}

/// Extract the USB instance path from a device interface path such as
/// `\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{28d78fad-...}`.
///
/// The instance is everything up to the interface class at the end. Windows
/// allows `#` in a USB serial number, so the first `#` does not end it.
pub fn instance_from_path(path: &str) -> Option<String> {
    let rest = path.splitn(3, '#').nth(2)?;
    let instance = match rest.rsplit_once("#{") {
        Some((instance, _class)) => instance,
        None => rest.split('#').next()?,
    };
    (!instance.is_empty()).then(|| instance.to_string())
}

/// Extract `(vid, pid)` from a device interface path.
pub fn vid_pid_from_path(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_ascii_lowercase();
    let vid_pos = lower.find("vid_")?;
    let vid = u16::from_str_radix(lower.get(vid_pos + 4..vid_pos + 8)?, 16).ok()?;
    let pid_pos = lower.find("pid_")?;
    let pid = u16::from_str_radix(lower.get(pid_pos + 4..pid_pos + 8)?, 16).ok()?;
    Some((vid, pid))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_port_name_safe(name: &str) {
        let token = name.strip_prefix(PORT_PREFIX).expect("prefix");
        assert!(name.len() < 200, "{name} too long");
        assert!(
            token
                .chars()
                .all(|c| c.is_ascii_graphic() && !matches!(c, '\\' | ',' | ':' | '/' | ';')),
            "unsafe token {token:?}"
        );
    }

    #[test]
    fn parses_typical_1284_string() {
        let id = Ieee1284Id::parse("MFG:Rongta;MDL:RP80;CMD:ESC/POS,ESCPOS;SN:ABC123;");
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.model.as_deref(), Some("RP80"));
        assert_eq!(id.serial(), Some("ABC123"));
    }

    #[test]
    fn parses_long_key_spellings() {
        let id = Ieee1284Id::parse("MANUFACTURER:Rongta;MODEL:RP58;COMMAND SET:ESC/POS;");
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.model.as_deref(), Some("RP58"));
        assert_eq!(id.command_set.as_deref(), Some("ESC/POS"));
    }

    #[test]
    fn does_not_hex_decode_values() {
        let id = Ieee1284Id::parse("MFG:526f6e677461;SN:41424344;");
        assert_eq!(id.manufacturer.as_deref(), Some("526f6e677461"));
        assert_eq!(id.serial(), Some("41424344"));
        assert_ne!(
            DeviceId::from_parts(Some("41424344"), "x"),
            DeviceId::from_parts(Some("ABCD"), "x")
        );
    }

    #[test]
    fn handles_missing_and_empty_fields() {
        let id = Ieee1284Id::parse("MFG:;SN:;DES:Thermal printer");
        assert_eq!(id.manufacturer.as_deref(), Some(""));
        assert_eq!(id.serial(), None);
        assert_eq!(id.description.as_deref(), Some("Thermal printer"));
    }

    #[test]
    fn strips_control_characters_and_bounds_fields() {
        let long = "M".repeat(5000);
        let id = Ieee1284Id::parse(&format!("MFG:Ron\u{0}gta\r\n;MDL:{long};SN:\u{1b}X1\u{7};"));
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.model.as_ref().unwrap().len(), MAX_1284_FIELD_LEN);
        assert_eq!(id.serial(), Some("X1"));
    }

    #[test]
    fn hidden_characters_become_visible() {
        let id = Ieee1284Id::parse(
            "MDL:RP332\u{202E}2EVIL\u{200B};SN:A\u{200B}1\u{2028}\u{FEFF}\u{2066};MFG:\u{61C}x;",
        );
        assert_eq!(id.model.as_deref(), Some("RP332\u{FFFD}2EVIL\u{FFFD}"));
        assert_eq!(id.serial(), Some("A\u{FFFD}1\u{FFFD}\u{FFFD}\u{FFFD}"));
        assert_eq!(id.manufacturer.as_deref(), Some("\u{FFFD}x"));
        assert_ne!(DeviceId::serial(id.serial().unwrap()), DeviceId::serial("A1"));
        // Visible characters of any script stay.
        assert_eq!(clean_field(" \u{416}\u{4E2D} \u{E9} "), "\u{416}\u{4E2D} \u{E9}");
    }

    #[test]
    fn an_empty_repeat_does_not_erase_a_value() {
        let id = Ieee1284Id::parse("MFG:RONGTA;SN:GD1;SERN:;MANUFACTURER:;");
        assert_eq!(id.serial(), Some("GD1"));
        assert_eq!(id.manufacturer.as_deref(), Some("RONGTA"));
        let id = Ieee1284Id::parse("SERN:;SN:GD1;");
        assert_eq!(id.serial(), Some("GD1"));
        // The last value that is not empty still wins.
        let id = Ieee1284Id::parse("SN:GD1;SERN:GD2;");
        assert_eq!(id.serial(), Some("GD2"));
    }

    #[test]
    fn device_response_strips_length_prefix() {
        let body = b"MFG:Rongta;MDL:RP80;SN:X1;";
        // IEEE 1284 convention: length includes the 2 prefix bytes.
        let mut buf = ((body.len() + 2) as u16).to_be_bytes().to_vec();
        buf.extend_from_slice(body);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), Some("X1"));
        assert!(id.extra.is_empty());

        // Length that counts only the string.
        let mut buf = (body.len() as u16).to_be_bytes().to_vec();
        buf.extend_from_slice(body);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), Some("X1"));
    }

    #[test]
    fn device_response_serial_first_and_low_byte_is_separator() {
        // 0x3A is ':' and 0x3B is ';' - the prefix must never be parsed.
        let mut body = b"SN:ABC;MFG:Rongta;".to_vec();
        body.resize(0x3A - 2, b' ');
        let mut buf = vec![0x00, 0x3A];
        buf.extend_from_slice(&body);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.serial(), Some("ABC"));
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
    }

    #[test]
    fn device_response_ignores_bytes_past_declared_length() {
        let body = b"MFG:Rongta;";
        let mut buf = ((body.len() + 2) as u16).to_be_bytes().to_vec();
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"SN:junk;");
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.serial(), None);
    }

    #[test]
    fn device_response_with_little_endian_length() {
        // 0x45 0x00: big-endian that is 17664, far more than was returned;
        // little-endian it is the real length 69.
        let mut body = b"MFG:Rongta;MDL:RP80;SN:LE1;".to_vec();
        body.resize(0x45 - 2, b' ');
        let mut buf = vec![0x45, 0x00];
        buf.extend_from_slice(&body);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), Some("LE1"));
        assert!(id.extra.is_empty(), "{:?}", id.extra);

        // Serial first, length counting only the string, little-endian.
        let body = b"SN:LE2;MFG:Rongta;".to_vec();
        let mut buf = (body.len() as u16).to_le_bytes().to_vec();
        buf.extend_from_slice(&body);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.serial(), Some("LE2"));
        assert!(id.extra.is_empty(), "{:?}", id.extra);
    }

    #[test]
    fn device_response_prefix_that_fits_nowhere_is_skipped() {
        // Neither byte order fits and the buffer does not start like a key:
        // the two bytes are a (bad) prefix, not part of the first key.
        let mut buf = vec![0x7F, 0x7F];
        buf.extend_from_slice(b"MFG:Rongta;SN:X;");
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), Some("X"));
    }

    #[test]
    fn device_response_rejects_short_or_empty() {
        assert_eq!(Ieee1284Id::from_device_response(&[]), None);
        assert_eq!(Ieee1284Id::from_device_response(&[0x00]), None);
        assert_eq!(Ieee1284Id::from_device_response(&[0x00, 0x02]), None);
        assert_eq!(
            Ieee1284Id::from_device_response(&[0x00, 0x10, 0, 0, 0]),
            None
        );
    }

    #[test]
    fn device_response_without_a_field_is_no_id() {
        assert_eq!(Ieee1284Id::from_device_response(b"\x00\x06junk"), None);
        assert_eq!(Ieee1284Id::from_device_response(b"\x00\x06;;;;"), None);
        // A field this parser does not know still makes it an ID.
        let id = Ieee1284Id::from_device_response(b"\x00\x07VER:1").unwrap();
        assert_eq!(id.extra, [("VER".to_string(), "1".to_string())]);
    }

    #[test]
    fn device_response_with_a_little_endian_length_that_looks_small() {
        // 00 01: big-endian that is 1, little-endian the real length 256.
        let mut buf = vec![0x00, 0x01];
        buf.extend_from_slice(b"MFG:Rongta;MDL:RP80;SN:LE3;DES:");
        buf.resize(255, b'x');
        buf.push(b';');
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.serial(), Some("LE3"));
        assert_eq!(id.description.map(|d| d.len()), Some(222));
        // A small big-endian length counts when the other reading does not
        // fit the response.
        let id = Ieee1284Id::from_device_response(b"\x00\x0dMFG:Rongta;SN:junk;").unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), None);
    }

    #[test]
    fn a_cut_response_is_not_read_with_the_wrong_byte_order() {
        // 01 00: the real length is 256, of which 40 bytes arrived. Read as
        // little-endian it is 1, which would leave a single character.
        let mut buf = vec![0x01, 0x00];
        buf.extend_from_slice(b"MFG:Rongta;MDL:RP80;SN:C1;DES:a long te");
        assert_eq!(declared_len(&buf), None);
        let id = Ieee1284Id::from_device_response(&buf).unwrap();
        assert_eq!(id.serial(), Some("C1"));
    }

    #[test]
    fn serials_that_are_not_utf8_stay_distinct() {
        let parse = |serial: &[u8]| {
            let mut buf = vec![0x00, 0x00];
            buf.extend_from_slice(b"MFG:Rongta;SN:");
            buf.extend_from_slice(serial);
            buf.push(b';');
            buf[1] = buf.len() as u8;
            Ieee1284Id::from_device_response(&buf).unwrap()
        };
        let a = parse(&[0xB0, 0xA1, 0xB0, 0xA2]);
        let b = parse(&[0xB1, 0xA3, 0xB4, 0xA5]);
        let c = parse(&[0x81, 0x82]);
        let ids: Vec<_> = [&a, &b, &c]
            .map(|id| DeviceId::serial(id.serial().unwrap()))
            .to_vec();
        assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2], "{ids:?}");
        for id in &ids {
            assert_port_name_safe(&id.port_name());
        }
        // The other fields, and an ID that is UTF-8, read as before.
        assert_eq!(a.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(parse("K\u{E4}se".as_bytes()).serial(), Some("K\u{E4}se"));
    }

    #[test]
    fn device_response_without_prefix_is_accepted() {
        let id = Ieee1284Id::from_device_response(b"MFG:Rongta;SN:Z9;").unwrap();
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.serial(), Some("Z9"));
    }

    #[test]
    fn identity_prefers_serial() {
        let id = DeviceId::from_parts(Some("SN123"), "5&1&0");
        assert_eq!(id, DeviceId::Serial("SN123".into()));
        assert_eq!(id.port_name(), "RongtaUSB PORT:SN-SN123");
    }

    #[test]
    fn identity_falls_back_to_instance() {
        let id = DeviceId::from_parts(None, "5&2a5d1e1&0&2");
        assert_eq!(id, DeviceId::Instance("5&2a5d1e1&0&2".into()));
        assert_eq!(id.port_name(), "RongtaUSB PORT:ID-5&2a5d1e1&0&2");
        assert_port_name_safe(&id.port_name());
    }

    #[test]
    fn distinct_devices_get_distinct_ports() {
        // The historical bug: two identical printers shared one port.
        let a = DeviceId::from_parts(Some("A0001"), "5&1&0");
        let b = DeviceId::from_parts(Some("A0002"), "5&1&0");
        assert_ne!(a.port_name(), b.port_name());
    }

    #[test]
    fn sanitizing_is_injective_for_distinct_raw_values() {
        let raws = ["A:1", "A/1", "A 1", "A_1", "A\\1", "Ä1", "Ö1", "abc", "ABC"];
        let names: Vec<String> = raws
            .iter()
            .map(|r| DeviceId::from_parts(Some(r), "x").port_name())
            .collect();
        for name in &names {
            assert_port_name_safe(name);
        }
        let mut unique = names.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), names.len(), "{names:?}");
        let a = DeviceId::from_parts(None, "A&B");
        let b = DeviceId::from_parts(None, "A_B");
        assert_ne!(a.port_name(), b.port_name());
    }

    #[test]
    fn identity_comparison_is_case_sensitive() {
        assert_ne!(DeviceId::serial("abc"), DeviceId::serial("ABC"));
        assert_ne!(
            DeviceId::serial("abc").port_name(),
            DeviceId::serial("ABC").port_name()
        );
    }

    #[test]
    fn long_serial_is_bounded_and_stable() {
        let a = "S".repeat(1000);
        let mut b = a.clone();
        b.push('T');
        let ia = DeviceId::serial(&a);
        let ib = DeviceId::serial(&b);
        assert_ne!(ia, ib);
        assert_eq!(ia, DeviceId::serial(&a), "hash must be stable");
        assert!(ia.token().len() <= 3 + MAX_SERIAL_TOKEN_LEN);
        assert_port_name_safe(&ia.port_name());
        let inst = DeviceId::instance(&"I&".repeat(500));
        assert!(inst.token().len() <= 3 + MAX_INSTANCE_TOKEN_LEN);
        assert_port_name_safe(&inst.port_name());
    }

    #[test]
    fn sanitizing_is_idempotent() {
        for raw in ["A:1", "plain", &"x".repeat(300), "a~b", "  sp  "] {
            let once = sanitize_component(raw, MAX_SERIAL_TOKEN_LEN);
            assert_eq!(sanitize_component(&once, MAX_SERIAL_TOKEN_LEN), once);
            let id = DeviceId::serial(raw);
            assert_eq!(id.normalized(), id);
            assert_eq!(DeviceId::Serial(raw.to_string()).token(), id.token());
        }
    }

    #[test]
    fn display_round_trips_through_from_str() {
        for id in [
            DeviceId::serial("A:1 x"),
            DeviceId::serial("ABC123"),
            DeviceId::instance("5&2a5d1e1&0&2"),
        ] {
            let parsed: DeviceId = id.to_string().parse().unwrap();
            assert_eq!(parsed, id);
        }
        // Legacy raw values are normalized on parse.
        let legacy: DeviceId = "serial:A:1".parse().unwrap();
        assert_eq!(legacy, DeviceId::serial("A:1"));
        assert!("bogus".parse::<DeviceId>().is_err());
        assert!("serial:".parse::<DeviceId>().is_err());
    }

    #[test]
    fn legacy_port_names_match_earlier_versions() {
        assert_eq!(legacy_token("5&2a5d1e1&0&2"), "5_2a5d1e1_0_2");
        assert_eq!(legacy_token("A.b-c_d"), "A.b-c_d");
        assert_eq!(legacy_token("x y\\z~"), "x_y_z_");
        assert_eq!(
            legacy_instance_port_name("5&2a5d1e1&0&2"),
            "RongtaUSB PORT:ID-5_2a5d1e1_0_2"
        );
    }

    #[test]
    fn fnv_is_reference_value() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn parses_instance_and_vid_pid_from_path() {
        let path =
            r"\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}";
        assert_eq!(instance_from_path(path).as_deref(), Some("5&2a5d1e1&0&2"));
        assert_eq!(vid_pid_from_path(path), Some((0x0dd4, 0x0285)));
    }

    #[test]
    fn an_instance_may_contain_a_number_sign() {
        let path = |instance: &str| {
            format!(r"\\?\usb#vid_0fe6&pid_811e#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}")
        };
        for instance in ["ab#1", "ab#2", "#", "a#{b"] {
            assert_eq!(instance_from_path(&path(instance)).as_deref(), Some(instance));
        }
        assert_ne!(DeviceId::instance("ab#1"), DeviceId::instance("ab#2"));
        assert_eq!(instance_from_path(&path("")), None);
        // Without the interface class at the end, as before.
        assert_eq!(instance_from_path(r"\\?\usb#vid_1&pid_2#5&1").as_deref(), Some("5&1"));
        assert_eq!(instance_from_path(r"\\?\usb#vid_1&pid_2#5&1#x").as_deref(), Some("5&1"));
        assert_eq!(instance_from_path(r"\\?\usb#vid_1&pid_2"), None);
    }
}
