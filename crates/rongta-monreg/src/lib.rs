//! Port-name and setting validators, the monitor constants and the
//! registry store under `HKLM\SOFTWARE\wrongta`.
//!
//! The port monitor of earlier versions (`rongta_mon.dll`) is gone from
//! this project. Its name and DLL name stay here so the installer can
//! recognise and remove an old registration.
//!
//! # Registry store
//!
//! ```text
//! HKLM\SOFTWARE\wrongta
//!     IncludeUsbIds  REG_MULTI_SZ  USB IDs opted in (`usb-ids`), the only
//!                                  value this project writes
//!     ToolPath       REG_SZ        written by earlier installs, never read,
//!                                  no longer written
//!     Ports\<port>                 left by development builds after v0.3.0:
//!                                  never created or written. `install`
//!                                  removes the whole key (see [`legacy`])
//! ```
//!
//! The settings of the app live in each user's INI files
//! (`%APPDATA%\Wrongta`). Port names must be well-formed RongtaUSB port
//! names ([`is_valid_port_name`]) and secret settings (such as the Wi-Fi
//! key) are never written, returned or listed.

use std::fmt;

use rongta_settings::SettingValue;
use rongta_usb::DeviceId;

pub use rongta_usb::PORT_PREFIX;

pub mod legacy;
pub mod monitor_secrets;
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

/// Registry key (below `HKEY_LOCAL_MACHINE`) that holds the printer
/// records and settings. It lives outside the spooler's `Monitors` key:
/// queues print through Windows' own USB port monitor, no port monitor of
/// this project is registered, and the vendor's monitor uses the
/// [`MONITOR_KEY`] name.
pub const STORE_KEY: &str = r"SOFTWARE\wrongta";

/// Security descriptor [`STORE_KEY`] is created with: owner Administrators,
/// a protected DACL (nothing inherited from `HKLM\SOFTWARE`) giving SYSTEM
/// and Administrators full control, and Users and ALL APPLICATION PACKAGES
/// read access. Sub keys inherit it.
pub const STORE_SDDL: &str = "O:BAG:SYD:P(A;CI;KA;;;SY)(A;CI;KA;;;BA)(A;CI;KR;;;BU)(A;CI;KR;;;AC)";

/// Rights that let a holder change the key, its values, its sub keys or
/// its security: KEY_SET_VALUE, KEY_CREATE_SUB_KEY, KEY_CREATE_LINK,
/// DELETE, WRITE_DAC, WRITE_OWNER, GENERIC_ALL and GENERIC_WRITE. The
/// shared rule's registry rights (`rongta_usb::trust::KEY_WRITE_RIGHTS`).
pub const STORE_WRITE_RIGHTS: u32 = rongta_usb::trust::KEY_WRITE_RIGHTS;

/// One ACE of the store key's DACL, as read from Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreAce {
    /// An access-denied ACE. Every other ACE type counts as allowing.
    pub deny: bool,
    /// The ACE applies to sub keys only (INHERIT_ONLY_ACE).
    pub inherit_only: bool,
    pub mask: u32,
    /// String SID (`S-1-5-18`).
    pub sid: String,
}

/// True when the store key can be trusted: a trusted owner, a DACL
/// (`None` means no DACL, which grants everyone everything) and no allow
/// ACE that gives write rights to another account. The trusted accounts
/// are the shared rule's (`rongta_usb::trust::is_trusted_sid`: SYSTEM,
/// Administrators and TrustedInstaller). CREATOR OWNER (`S-1-3-0`) is
/// accepted on inherit-only ACEs, since only accounts that may create sub
/// keys become creators. Other inherit-only write grants are refused, so
/// sub keys created later cannot inherit write rights for another account
/// (stricter than the shared rule, which looks at the object itself only).
pub fn store_acl_trusted(owner: &str, dacl: Option<&[StoreAce]>) -> bool {
    let trusted = rongta_usb::trust::is_trusted_sid;
    let Some(aces) = dacl else {
        return false;
    };
    trusted(owner)
        && aces.iter().all(|ace| {
            ace.deny
                || ace.mask & STORE_WRITE_RIGHTS == 0
                || trusted(&ace.sid)
                || (ace.inherit_only && ace.sid == "S-1-3-0")
        })
}

#[cfg(test)]
mod store_acl_tests {
    use super::*;

    fn ace(sid: &str, mask: u32) -> StoreAce {
        StoreAce {
            deny: false,
            inherit_only: false,
            mask,
            sid: sid.into(),
        }
    }

    const KEY_ALL: u32 = 0xF003F;
    const KEY_READ: u32 = 0x20019;

    #[test]
    fn the_created_dacl_is_trusted() {
        let aces = [
            ace("S-1-5-18", KEY_ALL),
            ace("S-1-5-32-544", KEY_ALL),
            ace("S-1-5-32-545", KEY_READ),
            ace("S-1-15-2-1", KEY_READ),
        ];
        assert!(store_acl_trusted("S-1-5-32-544", Some(&aces)));
    }

    #[test]
    fn other_writers_owners_and_null_dacls_are_refused() {
        let users_write = [ace("S-1-5-32-545", 0x0002)];
        assert!(!store_acl_trusted("S-1-5-32-544", Some(&users_write)));
        let generic = [ace("S-1-1-0", 0x4000_0000)];
        assert!(!store_acl_trusted("S-1-5-18", Some(&generic)));
        assert!(!store_acl_trusted("S-1-5-21-1-2-3-1001", Some(&[])));
        assert!(!store_acl_trusted("S-1-5-18", None));
    }

    #[test]
    fn deny_aces_and_creator_owner_inheritance_are_fine() {
        let mut creator = ace("S-1-3-0", KEY_ALL);
        creator.inherit_only = true;
        let mut deny = ace("S-1-1-0", KEY_ALL);
        deny.deny = true;
        assert!(store_acl_trusted("S-1-5-18", Some(&[creator.clone(), deny])));
        creator.inherit_only = false;
        assert!(!store_acl_trusted("S-1-5-18", Some(&[creator])));
    }

    #[test]
    fn accounts_and_rights_are_the_shared_rule() {
        let installer = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
        assert!(store_acl_trusted(installer, Some(&[ace(installer, KEY_ALL)])));
        assert!(!store_acl_trusted("S-1-5-32-545", Some(&[])));
        assert_eq!(STORE_WRITE_RIGHTS, rongta_usb::trust::KEY_WRITE_RIGHTS);
        let mut users_sub_keys = ace("S-1-5-32-545", KEY_ALL);
        users_sub_keys.inherit_only = true;
        assert!(!store_acl_trusted("S-1-5-18", Some(&[users_sub_keys])));
    }
}

/// The USB port-name rule of `rongta-usb` (one rule for the names the
/// enumeration builds and the names the store and the installer accept).
pub use rongta_usb::is_valid_usb_port;

/// The record name whose stored `UsbPort` is `usb_port`, from `records`
/// (record name, stored `UsbPort`). `None` when no record or more than one
/// claims the port, since settings must never be applied to a guess.
pub fn record_for_usb_port<'a>(
    records: impl IntoIterator<Item = (&'a str, &'a str)>,
    usb_port: &str,
) -> Option<&'a str> {
    if !is_valid_usb_port(usb_port) {
        return None;
    }
    let mut found = records
        .into_iter()
        .filter(|(name, port)| is_valid_port_name(name) && port.eq_ignore_ascii_case(usb_port))
        .map(|(name, _)| name);
    let first = found.next()?;
    found.next().is_none().then_some(first)
}

#[cfg(test)]
mod usb_port_tests {
    use super::*;

    #[test]
    fn usb_port_names_are_validated() {
        assert!(is_valid_usb_port("USB001"));
        assert!(is_valid_usb_port("USB1234"));
        assert!(!is_valid_usb_port("USB01"));
        assert!(!is_valid_usb_port("usb001"));
        assert!(!is_valid_usb_port("USB001:"));
        assert!(!is_valid_usb_port("LPT1:"));
        assert!(!is_valid_usb_port("RongtaUSB PORT:SN-1"));
    }

    #[test]
    fn a_usb_port_maps_to_exactly_one_record() {
        let a = "RongtaUSB PORT:SN-GD100000000000001";
        let b = "RongtaUSB PORT:SN-GD1000000000A0002";
        let records = [(a, "USB001"), (b, "USB003")];
        assert_eq!(record_for_usb_port(records, "USB001"), Some(a));
        assert_eq!(record_for_usb_port(records, "usb003"), None);
        assert_eq!(record_for_usb_port(records, "USB003"), Some(b));
        assert_eq!(record_for_usb_port(records, "USB002"), None);
        let doubled = [(a, "USB001"), (b, "USB001")];
        assert_eq!(record_for_usb_port(doubled, "USB001"), None);
        let bad_name = [("not a record", "USB001")];
        assert_eq!(record_for_usb_port(bad_name, "USB001"), None);
    }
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
    /// The setting is kept in the Windows queue (print ticket or printer
    /// property) and is never persisted in the registry.
    InQueue(String),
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
            SettingError::InQueue(id) => {
                write!(f, "{id} is kept in the Windows printer settings of the queue, not in the registry")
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
        SettingValue::Signed(n) => n.to_string(),
        SettingValue::Text(s) => s.clone(),
    }
}

/// Validate a setting for storage and return its canonical registry text.
///
/// Rejects unknown ids, secret settings, queue settings
/// ([`rongta_settings::SettingDef::in_queue`]) and values that do not pass
/// [`rongta_settings::parse_value`].
pub fn canonical_setting(id: &str, raw: &str) -> Result<String, SettingError> {
    let def = rongta_settings::def(id).ok_or_else(|| SettingError::Unknown(id.to_string()))?;
    if def.is_secret() {
        return Err(SettingError::Secret(id.to_string()));
    }
    if def.in_queue() {
        return Err(SettingError::InQueue(id.to_string()));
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
            .find(|d| matches!(d.kind, rongta_settings::Kind::Toggle) && !d.in_queue())
            .expect("a toggle setting");
        // Queue settings are refused whatever the value, and retired keys
        // are unknown.
        for id in ["chinese_mode", "panel_buttons", "code_page", "feed_mm"] {
            assert_eq!(
                canonical_setting(id, "1"),
                Err(SettingError::InQueue(id.to_string()))
            );
        }
        assert!(matches!(
            canonical_setting("feed_lines", "3"),
            Err(SettingError::Unknown(_))
        ));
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

/// True when a monitor DLL name as the spooler reports it (`pDLLName`, a
/// bare name or a path) is this project's [`MONITOR_DLL`], ignoring ASCII
/// case. An empty name is never ours.
pub fn is_own_monitor_dll(dll: &str) -> bool {
    let file = dll.rsplit(['\\', '/']).next().unwrap_or(dll);
    file.eq_ignore_ascii_case(MONITOR_DLL)
}

#[cfg(test)]
mod monitor_dll_tests {
    use super::is_own_monitor_dll;

    #[test]
    fn own_monitor_dll_names() {
        for own in [
            "rongta_mon.dll",
            "RONGTA_MON.DLL",
            r"C:\Windows\System32\rongta_mon.dll",
            "C:/x/rongta_mon.dll",
        ] {
            assert!(is_own_monitor_dll(own), "{own}");
        }
        for other in ["RongtaUSBMon.dll", "rongta_mon.dll.bak", "", r"C:\x\", "rongta_mon"] {
            assert!(!is_own_monitor_dll(other), "{other}");
        }
    }
}

/// The old port monitor's store (`HKLM\SOFTWARE\wrongta\Ports`) is never
/// created or written again. The registry code only
/// compiles for Windows and the host tests run elsewhere, so these tests
/// read the source: they fail when someone adds a writer.
#[cfg(test)]
mod no_ports_writer_tests {
    const REGISTRY: &str = include_str!("registry.rs");

    /// The functions of `source` as (name, text), split at top-level `fn`.
    fn functions(source: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for piece in source.split("\nfn ").flat_map(|p| p.split("\npub fn ")).skip(1) {
            let name: String = piece.chars().take_while(|c| *c == '_' || c.is_alphanumeric()).collect();
            let body = piece.split("\n}\n").next().unwrap_or("").to_string();
            out.push((name, body));
        }
        out
    }

    fn calling<'a>(fns: &'a [(String, String)], call: &str) -> Vec<&'a str> {
        fns.iter()
            .filter(|(_, body)| body.contains(call))
            .map(|(name, _)| name.as_str())
            .collect()
    }

    #[test]
    fn only_the_store_root_itself_can_be_created() {
        let fns = functions(REGISTRY);
        assert!(fns.len() > 10, "split failed: {}", fns.len());
        let creators = calling(&fns, "RegCreateKeyExW(");
        assert_eq!(creators, vec!["create_store_root", "create_root_key"]);
        for (name, body) in &fns {
            if creators.contains(&name.as_str()) {
                assert!(body.contains("monitor_path(None)"), "{name}");
                assert!(!body.contains("monitor_path(sub") && !body.contains("monitor_path(Some"), "{name}");
            }
        }
        // create_root_key takes no sub key, and only the opt-in list uses it.
        assert!(REGISTRY.contains("fn create_root_key() -> io::Result<Key>"));
        assert_eq!(calling(&fns, "create_root_key("), vec!["create_root_key", "save_opt_in_ids"]);
        // Sub keys are only ever opened (RegOpenKeyExW cannot create).
        assert_eq!(calling(&fns, "monitor_path(sub)"), vec!["open_key"]);
        assert!(!REGISTRY.contains("monitor_path(Some"));
    }

    #[test]
    fn the_only_value_written_is_the_usb_id_opt_in() {
        let fns = functions(REGISTRY);
        assert_eq!(calling(&fns, "RegSetValueExW("), vec!["write_value"]);
        assert_eq!(calling(&fns, "write_value("), vec!["write_value", "save_opt_in_ids"]);
        assert_eq!(calling(&fns, "RegDeleteValueW("), vec!["delete_value"]);
        assert_eq!(REGISTRY.matches("RegDeleteValueW(").count(), 1);
        assert_eq!(
            calling(&fns, "delete_value("),
            vec!["delete_value", "save_opt_in_ids", "delete_monitor_secret"]
        );
        // Both stores use the same constant for the Ports sub key.
        assert!(calling(&fns, "\"Ports\"").is_empty());
        assert!(REGISTRY.contains("const PORTS: &str = \"Ports\";"));
        assert_eq!(
            calling(&fns, "wide(PORTS)"),
            vec!["open_ports_no_follow", "delete_ports_key", "open_monitor_ports"]
        );
        assert_eq!(calling(&fns, "RegDeleteTreeW("), vec!["delete_ports_key"]);
        let delete = &fns.iter().find(|(n, _)| n == "delete_ports_key").unwrap().1;
        assert!(delete.contains("wide(PORTS)") && delete.contains("open_key(None,"));
        // Keys below the root are opened without following links.
        assert_eq!(calling(&fns, "REG_OPTION_OPEN_LINK"), vec!["open_no_follow"]);
        assert_eq!(
            calling(&fns, "open_monitor_key("),
            vec!["open_monitor_key", "open_monitor_ports", "monitor_settings"]
        );
        assert_eq!(
            calling(&fns, "open_no_follow("),
            vec!["open_no_follow", "open_ports_no_follow", "ports_tree_entries", "open_monitor_key"]
        );
    }

    #[test]
    fn the_programs_call_no_store_writer() {
        // Every program that links this crate, with the registry functions
        // it may call. A new call to anything else fails here.
        let allowed = [
            "store_root_report",
            "save_opt_in_ids",
            "remove_legacy_ports",
            "legacy_ports_report",
            "remove_monitor_secrets",
            "monitor_secrets_report",
        ];
        for (file, source) in [
            ("rongta-driver/src/install.rs", include_str!("../../rongta-driver/src/install.rs")),
            ("rongta-driver/src/usb_opt_in.rs", include_str!("../../rongta-driver/src/usb_opt_in.rs")),
            ("rongta-tool/src/main.rs", include_str!("../../rongta-tool/src/main.rs")),
            ("rongta-ui/src/oemui.rs", include_str!("../../rongta-ui/src/oemui.rs")),
            ("rongta-gui/src/gui.rs", include_str!("../../rongta-gui/src/gui.rs")),
        ] {
            for (i, _) in source.match_indices("registry::") {
                let name: String = source[i + "registry::".len()..]
                    .chars()
                    .take_while(|c| *c == '_' || c.is_alphanumeric())
                    .collect();
                assert!(allowed.contains(&name.as_str()), "{file} calls registry::{name}");
            }
        }
    }
}
