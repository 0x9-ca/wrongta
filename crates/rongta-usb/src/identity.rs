//! Stable identity for USB receipt printers.
//!
//! The original driver identified a printer by its USB VID/PID pair and then
//! always opened the *first* matching device. Two identical printers were
//! therefore indistinguishable. Here every device gets a stable identity:
//!
//! 1. The serial number from the IEEE-1284 device ID string (`SN:`), when the
//!    firmware exposes one. This survives re-plugging into another USB port.
//! 2. Otherwise the USB instance path (`5&2a5d1e1&0&2`), which is unique per
//!    physical device while it stays in the same port.
//!
//! The identity is also embedded in the port name so every printer gets its
//! own port and its own open handle.

use std::fmt;

/// Prefix used by the original port monitor ("RongtaUSB PORT:").
///
/// We keep the prefix so existing queues keep a familiar port name, but the
/// suffix is now the stable device identity instead of an enumeration index.
pub const PORT_PREFIX: &str = "RongtaUSB PORT:";

/// Parsed IEEE-1284 device identification string.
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
    /// Keys are case-insensitive and may repeat; the last value wins, which is
    /// what Windows' own parser does. Values that are legal HEX strings are
    /// decoded as documented by IEEE 1284.
    pub fn parse(raw: &str) -> Self {
        let mut id = Ieee1284Id::default();
        for field in raw.split(';') {
            let Some((key, value)) = field.split_once(':') else { continue };
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let value = decode_value(value.trim());
            match key.to_ascii_uppercase().as_str() {
                "MFG" => id.manufacturer = Some(value),
                "MDL" => id.model = Some(value),
                "CMD" => id.command_set = Some(value),
                "CLS" => id.class = Some(value),
                "DES" => id.description = Some(value),
                "SN" => id.serial = Some(value),
                _ => id.extra.push((key.to_string(), value)),
            }
        }
        id
    }

    /// Serial number, trimmed and with empty values dropped.
    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
}

/// IEEE-1284 values may be stored as hexadecimal when they contain `;`, `:`,
/// control characters or non-ASCII bytes. Decode only unambiguous HEX values.
fn decode_value(value: &str) -> String {
    let is_hex = value.len() >= 2
        && value.len() % 2 == 0
        && value.bytes().all(|b| b.is_ascii_hexdigit());
    if is_hex {
        let bytes: Vec<u8> = value
            .as_bytes()
            .chunks(2)
            .filter_map(|pair| {
                let hi = (pair[0] as char).to_digit(16)?;
                let lo = (pair[1] as char).to_digit(16)?;
                Some((hi * 16 + lo) as u8)
            })
            .collect();
        if let Ok(text) = String::from_utf8(bytes) {
            if text.chars().all(|c| !c.is_control()) {
                return text;
            }
        }
    }
    value.to_string()
}

/// Stable identity of one physical USB printer.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceId {
    /// Serial number reported by the printer firmware.
    Serial(String),
    /// USB instance path, used when no serial number is available.
    Instance(String),
}

impl DeviceId {
    pub fn from_parts(serial: Option<&str>, instance: &str) -> Self {
        match serial.map(str::trim).filter(|s| !s.is_empty()) {
            Some(serial) => DeviceId::Serial(serial.to_string()),
            None => DeviceId::Instance(instance.to_string()),
        }
    }

    /// Short, filesystem- and registry-safe token used in port names.
    pub fn token(&self) -> String {
        match self {
            DeviceId::Serial(s) => format!("SN-{}", sanitize(s)),
            DeviceId::Instance(s) => format!("ID-{}", sanitize(s)),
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

/// Replace characters that are not valid in a port or registry key name.
fn sanitize(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out
}

/// Extract the USB instance path from a device interface path such as
/// `\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{28d78fad-...}`.
pub fn instance_from_path(path: &str) -> Option<String> {
    let mut parts = path.split('#');
    let _prefix = parts.next()?;
    let _vidpid = parts.next()?;
    let instance = parts.next()?;
    if instance.is_empty() {
        None
    } else {
        Some(instance.to_string())
    }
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

    #[test]
    fn parses_typical_1284_string() {
        let id = Ieee1284Id::parse("MFG:Rongta;MDL:RP80;CMD:ESC/POS,ESCPOS;SN:ABC123;");
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.model.as_deref(), Some("RP80"));
        assert_eq!(id.serial(), Some("ABC123"));
    }

    #[test]
    fn decodes_hex_values() {
        let id = Ieee1284Id::parse("MFG:526f6e677461;MDL:52503830;");
        assert_eq!(id.manufacturer.as_deref(), Some("Rongta"));
        assert_eq!(id.model.as_deref(), Some("RP80"));
    }

    #[test]
    fn handles_missing_and_empty_fields() {
        let id = Ieee1284Id::parse("MFG:;SN:;DES:Thermal printer");
        assert_eq!(id.manufacturer.as_deref(), Some(""));
        assert_eq!(id.serial(), None);
        assert_eq!(id.description.as_deref(), Some("Thermal printer"));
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
        assert_eq!(id.port_name(), "RongtaUSB PORT:ID-5_2a5d1e1_0_2");
    }

    #[test]
    fn distinct_devices_get_distinct_ports() {
        // The historical bug: two identical printers shared one port.
        let a = DeviceId::from_parts(Some("A0001"), "5&1&0");
        let b = DeviceId::from_parts(Some("A0002"), "5&1&0");
        assert_ne!(a.port_name(), b.port_name());
    }

    #[test]
    fn parses_instance_and_vid_pid_from_path() {
        let path = r"\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}";
        assert_eq!(instance_from_path(path).as_deref(), Some("5&2a5d1e1&0&2"));
        assert_eq!(vid_pid_from_path(path), Some((0x0dd4, 0x0285)));
    }
}
