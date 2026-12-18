//! Registry layout, validation and persistence shared with the Rongta USB
//! port monitor.
//!
//! The port monitor itself (`rongta_mon.dll`, crate `rongta-mon`) is a
//! `cdylib` whose only export is `InitializePrintMonitor2`. Everything other
//! crates need from it (the monitor name, the registry layout and the
//! registry helpers) lives here, in a plain library without any exported
//! symbols, so that linking it into the GUI, the CLI or the OEM UI DLL never
//! ships a working port monitor inside those binaries.
//!
//! # Registry layout
//!
//! ```text
//! HKLM\SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor
//!     ToolPath       REG_SZ    path of rongta-gui.exe (written by install;
//!                              nothing in this project reads it)
//!     Ports\<port>
//!         Identity   REG_SZ    stable device identity (`serial:...` / `instance:...`)
//!         DevicePath REG_SZ    device interface path recorded at install time
//!         Timeout    REG_DWORD I/O timeout in milliseconds
//!         Settings\<id> REG_SZ canonical setting value (never a secret)
//! ```
//!
//! Every helper validates its input: port names must be well-formed
//! RongtaUSB port names ([`is_valid_port_name`]), setting values must pass
//! the `rongta-settings` validation, and secret settings (such as the Wi-Fi
//! key) are never written, returned or listed. The key is readable by every
//! user.

use std::fmt;

use rongta_settings::SettingValue;
use rongta_usb::DeviceId;

pub use rongta_usb::PORT_PREFIX;

#[cfg(windows)]
pub mod registry;

/// Name under which the port monitor is registered with the spooler.
pub const MONITOR_NAME: &str = "RongtaUSB Printer Monitor";
/// File name of the port monitor DLL.
pub const MONITOR_DLL: &str = "rongta_mon.dll";
/// Registry key of the monitor, relative to `HKEY_LOCAL_MACHINE`. Must match
/// [`MONITOR_NAME`], the name used when the monitor is registered.
pub const MONITOR_KEY: &str =
    r"SYSTEM\CurrentControlSet\Control\Print\Monitors\RongtaUSB Printer Monitor";
/// Port description shown by the spooler UI.
pub const PORT_DESCRIPTION: &str = "Rongta USB Printer Port";

/// I/O timeout used when a port has no (valid) `Timeout` value.
pub const DEFAULT_TIMEOUT_MS: u32 = 3000;
/// Shortest accepted I/O timeout.
pub const MIN_TIMEOUT_MS: u32 = 100;
/// Longest accepted I/O timeout. The spooler's port thread blocks for at
/// most this long on a stalled printer.
pub const MAX_TIMEOUT_MS: u32 = 120_000;

/// Longest accepted port name (characters). Generated names are at most
/// `PORT_PREFIX` + `ID-` + `MAX_INSTANCE_TOKEN_LEN` characters long.
pub const MAX_PORT_NAME_LEN: usize = 200;
/// Longest accepted device interface path (characters).
pub const MAX_DEVICE_PATH_LEN: usize = 1024;

/// Stored configuration of one port.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PortConfig {
    /// Display form of a [`DeviceId`] (`serial:...` / `instance:...`).
    pub identity: Option<String>,
    /// Device interface path recorded when the port was created.
    pub device_path: Option<String>,
    /// I/O timeout in milliseconds.
    pub timeout_ms: Option<u32>,
}

impl PortConfig {
    /// The stored identity, parsed (see [`parse_identity`]).
    pub fn device_id(&self) -> Option<DeviceId> {
        self.identity.as_deref().and_then(parse_identity)
    }

    /// The I/O timeout to use (see [`clamp_timeout_ms`]).
    pub fn effective_timeout_ms(&self) -> u32 {
        clamp_timeout_ms(self.timeout_ms)
    }
}

/// Characters allowed in the part of a port name after [`PORT_PREFIX`].
///
/// This is the `rongta-usb` token alphabet (`[A-Za-z0-9-_.&]` plus the `~`
/// of a hash suffix). It excludes backslashes (registry key separators),
/// commas (port-list separators), colons, whitespace and control characters.
fn is_port_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '&' | '~')
}

/// True when `name` is a well-formed RongtaUSB port name: the exact
/// [`PORT_PREFIX`], then a non-empty token of the port alphabet, at most
/// [`MAX_PORT_NAME_LEN`] characters in total.
///
/// Port names are used as registry key names, so this is checked before any
/// registry access.
pub fn is_valid_port_name(name: &str) -> bool {
    port_token(name).is_some()
}

/// The token after [`PORT_PREFIX`] of a valid port name.
pub fn port_token(name: &str) -> Option<&str> {
    if name.len() > MAX_PORT_NAME_LEN {
        return None;
    }
    let token = name.strip_prefix(PORT_PREFIX)?;
    (!token.is_empty() && token.chars().all(is_port_token_char)).then_some(token)
}

/// The identity encoded in a port name (`SN-<serial>` or `ID-<instance>`).
pub fn identity_from_port_name(name: &str) -> Option<DeviceId> {
    let token = port_token(name)?;
    if let Some(serial) = token.strip_prefix("SN-").filter(|s| !s.is_empty()) {
        Some(DeviceId::serial(serial))
    } else {
        token
            .strip_prefix("ID-")
            .filter(|s| !s.is_empty())
            .map(DeviceId::instance)
    }
}

/// Parse a stored identity: the `serial:`/`instance:` display form, or a
/// bare legacy value, which earlier versions stored for instance paths.
pub fn parse_identity(stored: &str) -> Option<DeviceId> {
    if stored.chars().any(char::is_control) {
        return None;
    }
    match stored.parse::<DeviceId>() {
        Ok(id) => Some(id),
        Err(_) if stored.starts_with("serial:") || stored.starts_with("instance:") => None,
        Err(_) if !stored.trim().is_empty() => Some(DeviceId::instance(stored.trim())),
        Err(_) => None,
    }
}

/// The timeout to use for a stored value: missing values get
/// [`DEFAULT_TIMEOUT_MS`], anything else is clamped to
/// `MIN_TIMEOUT_MS..=MAX_TIMEOUT_MS` (so neither 0 nor `INFINITE`).
pub fn clamp_timeout_ms(stored: Option<u32>) -> u32 {
    stored
        .unwrap_or(DEFAULT_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS)
}

/// True when `path` looks like a device interface path (`\\?\...`): no
/// further backslash (so no `GLOBALROOT` or file system paths), no `/`, no
/// control characters, at most [`MAX_DEVICE_PATH_LEN`] characters.
pub fn is_valid_device_path(path: &str) -> bool {
    if path.chars().count() > MAX_DEVICE_PATH_LEN {
        return false;
    }
    let Some(rest) = path
        .strip_prefix(r"\\?\")
        .or_else(|| path.strip_prefix(r"\\.\"))
    else {
        return false;
    };
    !rest.is_empty()
        && !rest
            .chars()
            .any(|c| c == '\\' || c == '/' || c.is_control() || c.is_whitespace())
}

/// Why a setting cannot be stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingError {
    /// No setting with this id exists.
    Unknown(String),
    /// The setting is secret and is never persisted in the registry.
    Secret(String),
    /// The value failed validation.
    Invalid(String),
}

impl fmt::Display for SettingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingError::Unknown(id) => write!(f, "unknown setting {id}"),
            SettingError::Secret(id) => {
                write!(f, "{id} is secret and is not stored in the registry")
            }
            SettingError::Invalid(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SettingError {}

/// Registry text of a setting value: toggles as `1`/`0`, numbers in
/// decimal, text verbatim.
pub fn setting_text(value: &SettingValue) -> String {
    match value {
        SettingValue::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        SettingValue::Number(n) => n.to_string(),
        SettingValue::Text(s) => s.clone(),
    }
}

/// Validate a setting for storage and return its canonical registry text.
///
/// Rejects unknown ids, secret settings and values that do not pass
/// [`rongta_settings::parse_value`].
pub fn canonical_setting(id: &str, raw: &str) -> Result<String, SettingError> {
    let def = rongta_settings::def(id).ok_or_else(|| SettingError::Unknown(id.to_string()))?;
    if def.is_secret() {
        return Err(SettingError::Secret(id.to_string()));
    }
    rongta_settings::parse_value(id, raw)
        .map(|value| setting_text(&value))
        .map_err(SettingError::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_names_are_validated() {
        assert!(is_valid_port_name("RongtaUSB PORT:SN-12345678"));
        assert!(is_valid_port_name("RongtaUSB PORT:ID-5&2a5d1e1&0&2"));
        assert!(is_valid_port_name("RongtaUSB PORT:SN-A_B~0123456789abcdef"));
        // Legacy tokens keep working.
        assert!(is_valid_port_name("RongtaUSB PORT:ID-5_2a5d1e1_0_2"));
        assert!(is_valid_port_name("RongtaUSB PORT:1"));

        for bad in [
            "",
            "RongtaUSB PORT:",
            "rongtausb port:SN-1",
            "LPT1:",
            r"RongtaUSB PORT:SN-1\Settings",
            r"RongtaUSB PORT:..\..\x",
            "RongtaUSB PORT:SN-1,LPT1:",
            "RongtaUSB PORT:SN-1:2",
            "RongtaUSB PORT:SN 1",
            "RongtaUSB PORT:SN-1\0",
            "RongtaUSB PORT:SN-1\n",
            " RongtaUSB PORT:SN-1",
        ] {
            assert!(!is_valid_port_name(bad), "{bad:?} must be rejected");
        }
        let long = format!("{PORT_PREFIX}SN-{}", "A".repeat(MAX_PORT_NAME_LEN));
        assert!(!is_valid_port_name(&long));
    }

    #[test]
    fn generated_port_names_are_valid() {
        for id in [
            DeviceId::serial("12345678"),
            DeviceId::serial("weird serial/with\\chars,and:colons"),
            DeviceId::serial(&"X".repeat(500)),
            DeviceId::instance("5&2a5d1e1&0&2"),
            DeviceId::instance(&"7&abc&0&1".repeat(40)),
        ] {
            let name = id.port_name();
            assert!(is_valid_port_name(&name), "{name}");
            assert_eq!(identity_from_port_name(&name), Some(id.clone()));
        }
    }

    #[test]
    fn identity_from_port_name_needs_a_kind() {
        assert_eq!(identity_from_port_name("RongtaUSB PORT:1"), None);
        assert_eq!(identity_from_port_name("RongtaUSB PORT:SN-"), None);
        assert_eq!(identity_from_port_name("LPT1:"), None);
    }

    #[test]
    fn stored_identities_parse() {
        assert_eq!(parse_identity("serial:ABC"), Some(DeviceId::serial("ABC")));
        assert_eq!(
            parse_identity("instance:5&1&0&2"),
            Some(DeviceId::instance("5&1&0&2"))
        );
        // Legacy bare instance path.
        assert_eq!(
            parse_identity("5&1&0&2"),
            Some(DeviceId::instance("5&1&0&2"))
        );
        assert_eq!(parse_identity("serial:"), None);
        assert_eq!(parse_identity(""), None);
        assert_eq!(parse_identity("serial:A\u{1}"), None);
    }

    #[test]
    fn timeouts_are_clamped() {
        assert_eq!(clamp_timeout_ms(None), DEFAULT_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(0)), MIN_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(u32::MAX)), MAX_TIMEOUT_MS);
        assert_eq!(clamp_timeout_ms(Some(5000)), 5000);
        let cfg = PortConfig {
            timeout_ms: Some(u32::MAX),
            ..Default::default()
        };
        assert_eq!(cfg.effective_timeout_ms(), MAX_TIMEOUT_MS);
    }

    #[test]
    fn device_paths_are_validated() {
        assert!(is_valid_device_path(
            r"\\?\usb#vid_0dd4&pid_0285#5&2a5d1e1&0&2#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
        ));
        for bad in [
            "",
            r"\\?\",
            r"C:\Windows\x",
            r"\\?\GLOBALROOT\Device\Harddisk0",
            r"\\?\C:\x",
            "\\\\?\\usb#a\u{0}b",
            r"\\server\share",
        ] {
            assert!(!is_valid_device_path(bad), "{bad:?}");
        }
        assert!(!is_valid_device_path(&format!(r"\\?\{}", "a".repeat(2000))));
    }

    #[test]
    fn settings_are_canonical_and_never_secret() {
        // Find a toggle, a number/enum and a secret in the shared table.
        let toggle = rongta_settings::SETTING_DEFS
            .iter()
            .find(|d| matches!(d.kind, rongta_settings::Kind::Toggle))
            .expect("a toggle setting");
        assert_eq!(canonical_setting(toggle.id, "on").unwrap(), "1");
        assert_eq!(canonical_setting(toggle.id, "0").unwrap(), "0");
        assert!(matches!(
            canonical_setting(toggle.id, "maybe"),
            Err(SettingError::Invalid(_))
        ));

        let secret = rongta_settings::SETTING_DEFS
            .iter()
            .find(|d| d.is_secret())
            .expect("a secret setting");
        assert_eq!(
            canonical_setting(secret.id, "hunter22"),
            Err(SettingError::Secret(secret.id.to_string()))
        );
        assert!(matches!(
            canonical_setting("no_such_setting", "1"),
            Err(SettingError::Unknown(_))
        ));

        if let Some(text) = rongta_settings::SETTING_DEFS
            .iter()
            .find(|d| matches!(d.kind, rongta_settings::Kind::Text { .. }) && !d.is_secret())
        {
            assert!(canonical_setting(text.id, "bad\u{1}value").is_err());
        }
    }

    #[test]
    fn setting_text_round_trips() {
        assert_eq!(setting_text(&SettingValue::Bool(true)), "1");
        assert_eq!(setting_text(&SettingValue::Number(42)), "42");
        assert_eq!(setting_text(&SettingValue::Text(" a ".into())), " a ");
    }
}
