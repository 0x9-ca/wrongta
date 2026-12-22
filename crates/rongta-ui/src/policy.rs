//! Platform independent decisions made by the property page: which port a
//! queue's settings belong to, where the full tool may be launched from, and
//! which security descriptors make that location trustworthy.
//!
//! The Win32 glue in `oemui.rs` gathers the raw facts (port list, printer
//! name, SIDs and ACEs) and asks these functions what to do, so the rules can
//! be unit tested on any host.

use rongta_monreg::{is_valid_port_name, is_valid_usb_port};

/// Which port the property page edits for a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortTarget {
    /// Exactly one RongtaUSB port: settings can be edited.
    Single(String),
    /// The queue prints to several ports (printer pooling). Settings are per
    /// port, so the page does not guess which one to change. Holds the
    /// RongtaUSB ports of the pool (may be empty).
    Pooled(Vec<String>),
    /// The queue's port is not a `RongtaUSB PORT:` name (`USB001`, `LPT1:`,
    /// a TCP/IP port, ...).
    NotRongta(String),
    /// The queue is a connection to a printer shared by another computer:
    /// settings in this machine's registry would have no effect.
    Remote,
    /// The port could not be determined.
    Unknown,
}

impl PortTarget {
    /// The port whose settings may be read and written, if any.
    pub fn editable_port(&self) -> Option<&str> {
        match self {
            PortTarget::Single(port) => Some(port),
            _ => None,
        }
    }

    /// One-line description shown at the top of the page.
    pub fn describe(&self, printer: &str) -> String {
        match self {
            PortTarget::Single(port) => format!(
                "{printer} - port {port}. Changes are saved in your own Wrongta settings, the same ones the Wrongta app uses."
            ),
            PortTarget::Pooled(_) => format!(
                "{printer} prints to several ports. Edit the settings of each port with the full tool."
            ),
            PortTarget::NotRongta(port) => format!(
                "{printer} uses port {port}, and no connected Rongta printer was found on it. Read only."
            ),
            PortTarget::Remote => format!(
                "{printer} is shared by another computer. Change its settings on that computer."
            ),
            PortTarget::Unknown => format!("{printer}: the printer port could not be determined."),
        }
    }
}

/// True for a printer connection (`\\server\queue`) as opposed to a local
/// queue.
pub fn is_remote_printer(printer_name: &str) -> bool {
    printer_name.starts_with(r"\\")
}

/// Decide which port the page edits, from the printer name and the
/// spooler's `PRINTER_INFO_2.pPortName` (a comma separated list for pooled
/// printers).
pub fn classify_port(printer_name: &str, port_list: &str) -> PortTarget {
    classify_port_with(printer_name, port_list, |_| None)
}

/// [`classify_port`] for queues on Windows' own USB ports: a `USBxxx`
/// port counts as a Rongta port when `resolve_usb` names the connected
/// printer on it (its RongtaUSB port name, found by USB enumeration). The
/// page then edits that printer's settings in the user's profile.
pub fn classify_port_with(
    printer_name: &str,
    port_list: &str,
    resolve_usb: impl Fn(&str) -> Option<String>,
) -> PortTarget {
    if is_remote_printer(printer_name) {
        return PortTarget::Remote;
    }
    let ports: Vec<&str> = port_list
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let settings_key = |port: &str| -> Option<String> {
        if is_valid_port_name(port) {
            Some(port.to_string())
        } else if is_valid_usb_port(port) {
            resolve_usb(port).filter(|key| is_valid_port_name(key))
        } else {
            None
        }
    };
    match ports.as_slice() {
        [] => PortTarget::Unknown,
        [port] => match settings_key(port) {
            Some(key) => PortTarget::Single(key),
            None => PortTarget::NotRongta((*port).to_string()),
        },
        many => PortTarget::Pooled(many.iter().filter_map(|p| settings_key(p)).collect()),
    }
}

#[cfg(test)]
mod usb_port_tests {
    use super::*;

    const KEY: &str = "RongtaUSB PORT:SN-GD100000000000001";

    fn resolve(port: &str) -> Option<String> {
        (port == "USB001").then(|| KEY.to_string())
    }

    #[test]
    fn usb_ports_map_to_their_printer_record() {
        assert_eq!(
            classify_port_with("Receipt", "USB001", resolve),
            PortTarget::Single(KEY.to_string())
        );
        assert_eq!(
            classify_port_with("Receipt", "USB003", resolve),
            PortTarget::NotRongta("USB003".to_string())
        );
        assert_eq!(
            classify_port_with("Receipt", "LPT1:", resolve),
            PortTarget::NotRongta("LPT1:".to_string())
        );
        assert_eq!(
            classify_port_with("Receipt", "USB001,USB003", resolve),
            PortTarget::Pooled(vec![KEY.to_string()])
        );
        assert_eq!(
            classify_port_with(r"\\server\Receipt", "USB001", resolve),
            PortTarget::Remote
        );
    }

    #[test]
    fn a_bad_record_name_is_never_edited() {
        let bad = |_: &str| Some(r"..\Monitors".to_string());
        assert_eq!(
            classify_port_with("Receipt", "USB001", bad),
            PortTarget::NotRongta("USB001".to_string())
        );
    }

    #[test]
    fn without_a_resolver_usb_ports_stay_read_only() {
        assert_eq!(
            classify_port("Receipt", "USB001"),
            PortTarget::NotRongta("USB001".to_string())
        );
    }
}

// ---------------------------------------------------------------------------
// Launching the full tool
// ---------------------------------------------------------------------------

/// Folder under `%ProgramFiles%` the installer puts the tools in. It is
/// created with an administrators/SYSTEM-only DACL.
pub const INSTALL_SUBDIR: &str = "Wrongta";
/// File name of the full configuration tool.
pub const GUI_EXE: &str = "wrongta-gui.exe";

/// Directory and executable path of the full tool, given the Program Files
/// folder returned by `SHGetKnownFolderPath(FOLDERID_ProgramFiles)`.
///
/// Only a plain absolute drive path (`C:\...`) is accepted: no relative
/// names, UNC or device paths, `.`/`..` components, forward slashes or
/// control characters. The result is never a bare file name, so no search
/// path is ever involved.
pub fn gui_location(program_files: &str) -> Option<(String, String)> {
    let base = program_files.trim_end_matches('\\');
    let bytes = base.as_bytes();
    let drive_absolute =
        bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\';
    if !drive_absolute
        || base.len() > 200
        || base.contains('/')
        || base.chars().any(char::is_control)
        || base[3..]
            .split('\\')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return None;
    }
    let dir = format!(r"{base}\{INSTALL_SUBDIR}");
    let exe = format!(r"{dir}\{GUI_EXE}");
    Some((dir, exe))
}

// The trust rule is the one of `rongta-usb` (accounts, ACE types, fail
// closed on unknown ACE types). Only the rights checked here are the
// folder and file rights.
pub use rongta_usb::trust::{
    is_trusted_sid, ACE_ACCESS_ALLOWED, ACE_ACCESS_ALLOWED_CALLBACK,
    ACE_ACCESS_ALLOWED_CALLBACK_OBJECT, ACE_ACCESS_ALLOWED_OBJECT, ACE_INHERIT_ONLY,
};

/// File and folder rights that let a holder replace or add files, or change
/// the object's security (the shared `FILE_WRITE_RIGHTS`).
pub const WRITE_RIGHTS: u32 = rongta_usb::trust::FILE_WRITE_RIGHTS;

/// True when an ACE in the DACL of the tool's folder or executable lets
/// someone other than a trusted account ([`is_trusted_sid`]) write to it:
/// the shared rule [`rongta_usb::trust::ace_grants_untrusted_write`] with
/// [`WRITE_RIGHTS`]. Object, callback and unknown allow ACE types with
/// write rights count as untrusted grants (fail closed).
pub fn ace_grants_untrusted_write(
    ace_type: u8,
    ace_flags: u8,
    mask: u32,
    sid: Option<&str>,
) -> bool {
    rongta_usb::trust::ace_grants_untrusted_write(ace_type, ace_flags, mask, sid, WRITE_RIGHTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `NT SERVICE\TrustedInstaller`.
    const SID_TRUSTED_INSTALLER: &str =
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

    const PORT: &str = "RongtaUSB PORT:SN-12345678";

    #[test]
    fn single_rongta_port_is_editable() {
        let target = classify_port("Receipt", PORT);
        assert_eq!(target, PortTarget::Single(PORT.into()));
        assert_eq!(target.editable_port(), Some(PORT));
        // Whitespace and a trailing comma from the spooler are tolerated.
        assert_eq!(
            classify_port("Receipt", &format!(" {PORT},")),
            PortTarget::Single(PORT.into())
        );
    }

    #[test]
    fn pooled_ports_are_not_edited() {
        let other = "RongtaUSB PORT:SN-87654321";
        let target = classify_port("Receipt", &format!("{PORT},{other}"));
        assert_eq!(target, PortTarget::Pooled(vec![PORT.into(), other.into()]));
        assert_eq!(target.editable_port(), None);
        let mixed = classify_port("Receipt", &format!("LPT1:,{PORT}"));
        assert_eq!(mixed, PortTarget::Pooled(vec![PORT.into()]));
        assert_eq!(mixed.editable_port(), None);
    }

    #[test]
    fn foreign_and_malformed_ports_are_read_only() {
        for port in [
            "USB001",
            "LPT1:",
            "FILE:",
            "IP_192.168.1.5",
            "rongtausb port:SN-1",
            r"RongtaUSB PORT:SN-1\Settings",
            r"RongtaUSB PORT:..\..\x",
        ] {
            let target = classify_port("Receipt", port);
            assert_eq!(target, PortTarget::NotRongta(port.into()), "{port}");
            assert_eq!(target.editable_port(), None);
        }
        assert_eq!(classify_port("Receipt", ""), PortTarget::Unknown);
        assert_eq!(classify_port("Receipt", " , "), PortTarget::Unknown);
    }

    #[test]
    fn printer_connections_are_read_only() {
        assert_eq!(classify_port(r"\\server\Receipt", PORT), PortTarget::Remote);
        assert!(is_remote_printer(r"\\server\q"));
        assert!(!is_remote_printer("Receipt"));
    }

    #[test]
    fn descriptions_mention_the_printer() {
        for target in [
            PortTarget::Single(PORT.into()),
            PortTarget::Pooled(vec![]),
            PortTarget::NotRongta("LPT1:".into()),
            PortTarget::Remote,
            PortTarget::Unknown,
        ] {
            assert!(target.describe("Receipt").starts_with("Receipt"));
        }
    }

    #[test]
    fn gui_location_is_absolute_and_fixed() {
        assert_eq!(
            gui_location(r"C:\Program Files"),
            Some((
                r"C:\Program Files\Wrongta".to_string(),
                r"C:\Program Files\Wrongta\wrongta-gui.exe".to_string()
            ))
        );
        assert_eq!(
            gui_location(r"D:\Programs\"),
            Some((
                r"D:\Programs\Wrongta".to_string(),
                r"D:\Programs\Wrongta\wrongta-gui.exe".to_string()
            ))
        );
        for bad in [
            "",
            "Program Files",
            r"\Program Files",
            r"C:Program Files",
            r"\\server\share",
            r"\\?\C:\Program Files",
            r"C:\Program Files\..\Users\Public",
            r"C:\Program Files\.\x",
            r"C:\a\\b",
            "C:/Program Files",
            "C:\\Program\u{1}Files",
        ] {
            assert_eq!(gui_location(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn trusted_sids() {
        assert!(is_trusted_sid("S-1-5-18"));
        assert!(is_trusted_sid("S-1-5-32-544"));
        assert!(is_trusted_sid(SID_TRUSTED_INSTALLER));
        for untrusted in [
            "S-1-5-32-545",
            "S-1-5-11",
            "S-1-1-0",
            "S-1-3-0",
            "S-1-5-4",
            "",
        ] {
            assert!(!is_trusted_sid(untrusted), "{untrusted}");
        }
    }

    #[test]
    fn untrusted_write_grants_are_detected() {
        const READ_EXECUTE: u32 = 0x0012_00A9;
        const MODIFY: u32 = 0x0013_01BF;
        // Default Program Files subfolder: Users read/execute only.
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            READ_EXECUTE,
            Some("S-1-5-32-545")
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            Some("S-1-5-32-544")
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            0x1F01FF,
            Some("S-1-5-18")
        ));
        // CREATOR OWNER full control only applies to children.
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            ACE_INHERIT_ONLY | 0x03,
            0x1000_0000,
            Some("S-1-3-0")
        ));
        // Users or Authenticated Users with write access: refuse.
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            Some("S-1-5-32-545")
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0x10,
            0x2,
            Some("S-1-5-11")
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            0x4_0000,
            Some("S-1-1-0")
        ));
        // Unknown SID, or an object/callback allow ACE with write rights.
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            MODIFY,
            None
        ));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED_CALLBACK,
            0,
            MODIFY,
            None
        ));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED_OBJECT,
            0,
            READ_EXECUTE,
            None
        ));
        // Deny ACEs never weaken the check.
        assert!(!ace_grants_untrusted_write(1, 0, MODIFY, Some("S-1-1-0")));
        // An allow ACE type this code does not know, with write rights:
        // refused (fail closed, the shared rule).
        for unknown in [0x16u8, 0x20, 0x7F, 0xFF] {
            assert!(
                ace_grants_untrusted_write(unknown, 0, MODIFY, None),
                "type {unknown:#x}"
            );
        }
        // Compound allow ACE (type 4) with write rights: refused.
        assert!(ace_grants_untrusted_write(4, 0, MODIFY, None));
    }

    #[test]
    fn the_rule_is_the_shared_rule() {
        assert_eq!(WRITE_RIGHTS, rongta_usb::trust::FILE_WRITE_RIGHTS);
        for ace_type in 0..=u8::MAX {
            for flags in [0u8, ACE_INHERIT_ONLY, 0x03, 0x10] {
                for mask in [0u32, 0x0012_00A9, 0x0013_01BF, 0x1000_0000, 0x4_0000] {
                    for sid in [None, Some("S-1-5-18"), Some("S-1-1-0")] {
                        assert_eq!(
                            ace_grants_untrusted_write(ace_type, flags, mask, sid),
                            rongta_usb::trust::ace_grants_untrusted_write(
                                ace_type,
                                flags,
                                mask,
                                sid,
                                rongta_usb::trust::FILE_WRITE_RIGHTS
                            )
                        );
                    }
                }
            }
        }
    }
}
