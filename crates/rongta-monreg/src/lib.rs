//! Port-name validators, the names of the old port monitor and the registry
//! store under `HKLM\SOFTWARE\wrongta`.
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
//! (`%APPDATA%\Wrongta`), not here.

use rongta_settings::SettingValue;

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

/// Longest accepted port name (characters). Generated names are at most
/// `PORT_PREFIX` + `ID-` + `MAX_INSTANCE_TOKEN_LEN` characters long.
pub const MAX_PORT_NAME_LEN: usize = 200;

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
/// Port names are used in the names of profile files, and development builds
/// used them as registry key names.
pub fn is_valid_port_name(name: &str) -> bool {
    port_token(name).is_some()
}

/// Registry key (below `HKEY_LOCAL_MACHINE`) that holds the list of allowed
/// USB IDs. It lives outside the spooler's `Monitors` key: queues print
/// through Windows' own USB port monitor, no port monitor of this project is
/// registered, and the vendor's monitor uses the [`MONITOR_KEY`] name.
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

/// Why the store is not used when [`store_acl_trusted`] refuses its key.
pub fn untrusted_store_message() -> String {
    format!(
        "HKLM\\{STORE_KEY} can be changed by accounts other than SYSTEM and Administrators, so \
         it is not used. Delete it as an administrator and run install again"
    )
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
    fn the_message_about_an_untrusted_store_is_one_line() {
        let text = untrusted_store_message();
        assert!(text.starts_with(r"HKLM\SOFTWARE\wrongta can be changed by "), "{text}");
        assert!(!text.contains('\n') && !text.contains("  "), "{text}");
        // Its only backslashes are those of the key.
        assert_eq!(text.matches('\\').count(), 2, "{text}");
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

/// Text form of a setting value: toggles as `1`/`0`, numbers in decimal,
/// text verbatim. [`rongta_settings::parse_value`] reads it back.
pub fn setting_text(value: &SettingValue) -> String {
    match value {
        SettingValue::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        SettingValue::Number(n) => n.to_string(),
        SettingValue::Signed(n) => n.to_string(),
        SettingValue::Text(s) => s.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::DeviceId;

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
    /// The source of the registry module, with LF line endings also when git
    /// checked it out with CRLF.
    fn registry() -> String {
        include_str!("registry.rs").replace("\r\n", "\n")
    }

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

    /// `functions` does not see a function inside an `impl` or one that is
    /// `unsafe` or `pub(crate)`, so the calls that write are also counted in
    /// the whole file, and the calls nobody uses must not occur at all.
    #[test]
    fn no_other_call_in_the_file_writes() {
        let source = registry();
        for (call, count) in [
            ("RegCreateKeyExW(", 2),
            ("RegSetValueExW(", 1),
            ("RegDeleteTreeW(", 1),
            ("RegDeleteValueW(", 1),
        ] {
            assert_eq!(source.matches(call).count(), count, "{call}");
        }
        for call in [
            "RegCreateKeyW",
            "RegCreateKeyTransactedW",
            "RegSetValueW",
            "RegSetKeyValueW",
            "RegDeleteKeyW",
            "RegDeleteKeyExW",
            "RegDeleteKeyValueW",
            "RegRenameKey",
            "RegCopyTreeW",
            "RegRestoreKeyW",
            "RegReplaceKeyW",
            "NtDeleteKey",
            "NtSetValueKey",
        ] {
            assert!(!source.contains(call), "{call}");
        }
        // No alias hides a call from the counts, and no other module brings
        // its own.
        assert!(!source.contains(" as Reg"));
        for other in [include_str!("legacy.rs"), include_str!("monitor_secrets.rs")] {
            assert!(!other.contains("windows_sys"));
        }
    }

    #[test]
    fn a_checkout_with_crlf_reads_the_same() {
        let source = registry();
        assert!(!source.contains('\r'));
        let crlf = source.replace('\n', "\r\n").replace("\r\n", "\n");
        assert_eq!(functions(&crlf).len(), functions(&source).len());
    }

    #[test]
    fn only_the_store_root_itself_can_be_created() {
        let source = registry();
        let fns = functions(&source);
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
        assert!(source.contains("fn create_root_key() -> io::Result<Key>"));
        assert_eq!(calling(&fns, "create_root_key("), vec!["create_root_key", "save_opt_in_ids"]);
        // Sub keys are only ever opened (RegOpenKeyExW cannot create).
        assert_eq!(calling(&fns, "monitor_path(sub)"), vec!["open_key"]);
        assert!(!source.contains("monitor_path(Some"));
    }

    #[test]
    fn the_only_value_written_is_the_usb_id_opt_in() {
        let source = registry();
        let fns = functions(&source);
        assert_eq!(calling(&fns, "RegSetValueExW("), vec!["write_value"]);
        assert_eq!(calling(&fns, "write_value("), vec!["write_value", "save_opt_in_ids"]);
        assert_eq!(calling(&fns, "RegDeleteValueW("), vec!["delete_value"]);
        assert_eq!(
            calling(&fns, "delete_value("),
            vec!["delete_value", "save_opt_in_ids", "delete_monitor_secret"]
        );
        // Both stores use the same constant for the Ports sub key.
        assert!(calling(&fns, "\"Ports\"").is_empty());
        assert!(source.contains("const PORTS: &str = \"Ports\";"));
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
