//! USB VID/PID pairs recognized as receipt printers.
//!
//! Only [`RONGTA_USB_PRINTER_IDS`] are handled without asking. The other
//! IDs of [`KNOWN_USB_PRINTER_IDS`] belong to other vendors' devices or to
//! USB chips used in many products, so an administrator has to allow each
//! one (`wrongta-tool usb-ids add VID:PID` or `install --include-id`). The
//! allowed IDs are stored as `REG_MULTI_SZ` [`OPT_IN_VALUE`] under
//! `HKLM\`[`OPT_IN_KEY`], a key that only SYSTEM and Administrators can
//! write, and are read only when that key's owner and DACL show it.
//!
//! [`KNOWN_USB_PRINTER_IDS`] has 33 entries: the 32 recovered from the
//! string/pointer table in the original `ToolUseDll.dll` (data at VA
//! 0x1000c028), plus `0DD4:F10D`, which the ARM64 build of the original
//! `RongtaUSBMon.dll` additionally recognizes. The list covers Rongta's own
//! IDs and some IDs of other vendors' devices (for example `04B8:0202`,
//! `0A5F:00DC`).

use std::fmt;

/// These IDs require no administrator opt-in. Get-PnpDevice reported
/// `0FE6:811E` for two RP332 units. It is unclear which other IDs in
/// [`KNOWN_USB_PRINTER_IDS`] belong to Rongta.
pub const RONGTA_USB_PRINTER_IDS: &[(u16, u16)] = AUTOMATIC_USB_PRINTER_IDS;

/// Registry key below `HKLM` that holds the administrator's opt-in list.
pub const OPT_IN_KEY: &str = r"SOFTWARE\wrongta";
/// `REG_MULTI_SZ` value of [`OPT_IN_KEY`]: one `VID:PID` per string.
pub const OPT_IN_VALUE: &str = "IncludeUsbIds";
/// Largest accepted size of [`OPT_IN_VALUE`] in bytes. 33 IDs of 10 UTF-16
/// characters need 660 bytes.
pub const MAX_OPT_IN_BYTES: usize = 4096;

/// `(vid, pid)` pairs recognized by the original driver stack.
pub const KNOWN_USB_PRINTER_IDS: &[(u16, u16)] = &[
    (0x0FE6, 0x811E),
    (0x0FE6, 0x8800),
    (0x0FE6, 0x0905),
    (0x0FE6, 0x8110),
    (0x0FE6, 0x8116),
    (0x0FE6, 0x8117),
    (0x0FE6, 0x8118),
    (0x0FE6, 0x811A),
    (0x0FE6, 0x811B),
    (0x0FE6, 0x811C),
    (0x0FE6, 0x811D),
    (0x0FE6, 0x811F),
    (0x0FE6, 0x8120),
    (0x0DD4, 0x0285),
    (0x0DD4, 0xF106),
    (0x0DD4, 0xF107),
    (0x0DD4, 0xF10D),
    (0x1233, 0x2196),
    (0x5346, 0x3431),
    (0x0483, 0x5720),
    (0x04B8, 0x0202),
    (0x0A5F, 0x00DC),
    (0x0B3C, 0x0017),
    (0x0FE5, 0x811D),
    (0x0FE6, 0x034F),
    (0x0FE7, 0x811F),
    (0x20D1, 0x7008),
    (0x2730, 0x2008),
    (0x34D6, 0x01E1),
    (0x4348, 0x5584),
    (0x0D3A, 0x034D),
    (0x2717, 0x507D),
    (0x2ECC, 0x3010),
];

/// USB IDs this project handles without asking: Rongta's RP332
/// (`0FE6:811E`). Install creates queues only for these, and only these
/// may get Windows' `IgnoreHWSerNum` flag (with the user's consent).
///
/// This is the one place that decides it. An opt-in list for the other
/// [`KNOWN_USB_PRINTER_IDS`] belongs here too.
pub const AUTOMATIC_USB_PRINTER_IDS: &[(u16, u16)] = &[(0x0FE6, 0x811E)];

/// True when the VID/PID pair is handled automatically (see
/// [`AUTOMATIC_USB_PRINTER_IDS`]).
pub fn is_automatic(vid: u16, pid: u16) -> bool {
    AUTOMATIC_USB_PRINTER_IDS.contains(&(vid, pid))
}

/// Returns true when the VID/PID pair is in the known-printer table.
pub fn is_known_printer(vid: u16, pid: u16) -> bool {
    KNOWN_USB_PRINTER_IDS.contains(&(vid, pid))
}

/// True when the ID is in the known-printer table but is not handled,
/// because no administrator allowed it (`opted_in`, from [`opt_in_ids`]).
pub fn is_not_allowed_yet(vid: u16, pid: u16, opted_in: &[(u16, u16)]) -> bool {
    is_known_printer(vid, pid) && !is_handled(vid, pid, opted_in)
}

/// True when a device with this ID is handled: Rongta's own ID, or a known
/// ID that an administrator allowed (`opted_in`, from [`opt_in_ids`]).
pub fn is_handled(vid: u16, pid: u16, opted_in: &[(u16, u16)]) -> bool {
    is_automatic(vid, pid) || (is_known_printer(vid, pid) && opted_in.contains(&(vid, pid)))
}

/// Why the stored list of allowed USB IDs ([`OPT_IN_VALUE`]) is not used.
/// Only the IDs that need no permission are handled then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptInError {
    /// An account other than SYSTEM, Administrators and TrustedInstaller
    /// owns the registry key or can change it.
    Untrusted,
    /// The value is not a `REG_MULTI_SZ`.
    WrongType,
    /// The value is longer than [`MAX_OPT_IN_BYTES`].
    TooLarge,
    /// Windows could not open the key or read the value: its error code.
    Unreadable(i32),
}

impl OptInError {
    /// What an administrator can do about it. Allowing or removing an ID does
    /// not help, because it would replace a list nobody could read.
    pub fn advice(self) -> String {
        match self {
            OptInError::Untrusted => format!(
                "Delete the key HKLM\\{OPT_IN_KEY} as an administrator and allow the IDs again."
            ),
            OptInError::WrongType | OptInError::TooLarge => format!(
                "Delete the value {OPT_IN_VALUE} there as an administrator and allow the IDs again."
            ),
            OptInError::Unreadable(_) => "Try again as an administrator.".into(),
        }
    }
}

impl fmt::Display for OptInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "The list of allowed USB IDs in HKLM\\{OPT_IN_KEY} is not used: ")?;
        match self {
            OptInError::Untrusted => f.write_str(
                "accounts other than SYSTEM and Administrators own this registry key or can \
                 change it",
            ),
            OptInError::WrongType => write!(f, "the value {OPT_IN_VALUE} is not a REG_MULTI_SZ"),
            OptInError::TooLarge => write!(
                f,
                "the value {OPT_IN_VALUE} is longer than {MAX_OPT_IN_BYTES} bytes"
            ),
            OptInError::Unreadable(code) => {
                write!(f, "{}", std::io::Error::from_raw_os_error(*code))
            }
        }
    }
}

impl std::error::Error for OptInError {}

/// `VID:PID` as four upper-case hex digits each, for example `0FE6:8800`.
pub fn format_usb_id((vid, pid): (u16, u16)) -> String {
    format!("{vid:04X}:{pid:04X}")
}

/// Parse a `VID:PID` written exactly as four hex digits, a colon and four
/// hex digits (either case). Nothing else is accepted: no spaces, signs,
/// `0x` prefixes or other separators.
pub fn parse_usb_id(text: &str) -> Result<(u16, u16), String> {
    let bytes = text.as_bytes();
    let hex4 = |part: &[u8]| part.len() == 4 && part.iter().all(u8::is_ascii_hexdigit);
    if bytes.len() != 9 || bytes[4] != b':' || !hex4(&bytes[..4]) || !hex4(&bytes[5..]) {
        return Err(format!(
            "{text:?} is not a USB ID: write four hex digits, a colon and four hex digits, \
             for example 0FE6:8800"
        ));
    }
    // Only ASCII hex digits remain, so the slices are on char boundaries.
    let vid = u16::from_str_radix(&text[..4], 16).map_err(|e| e.to_string())?;
    let pid = u16::from_str_radix(&text[5..], 16).map_err(|e| e.to_string())?;
    Ok((vid, pid))
}

/// Accept an ID for the opt-in list: one of [`KNOWN_USB_PRINTER_IDS`] that
/// is not handled automatically already.
pub fn check_opt_in(id: (u16, u16)) -> Result<(u16, u16), String> {
    if RONGTA_USB_PRINTER_IDS.contains(&id) {
        return Err(format!(
            "{} is Rongta's own ID and is always handled",
            format_usb_id(id)
        ));
    }
    if !KNOWN_USB_PRINTER_IDS.contains(&id) {
        return Err(format!(
            "{} is not one of the receipt printer IDs this driver knows",
            format_usb_id(id)
        ));
    }
    Ok(id)
}

/// [`parse_usb_id`] followed by [`check_opt_in`].
pub fn parse_opt_in(text: &str) -> Result<(u16, u16), String> {
    parse_usb_id(text).and_then(check_opt_in)
}

/// The allowed IDs from the strings of [`OPT_IN_VALUE`]. A string that is
/// malformed, unknown or Rongta's own is ignored, duplicates are dropped and
/// at most twice the size of the known table is looked at.
pub fn opt_in_ids<'a>(entries: impl IntoIterator<Item = &'a str>) -> Vec<(u16, u16)> {
    let mut ids = Vec::new();
    for entry in entries.into_iter().take(2 * KNOWN_USB_PRINTER_IDS.len()) {
        if let Ok(id) = parse_opt_in(entry) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_no_duplicates() {
        let mut seen = KNOWN_USB_PRINTER_IDS.to_vec();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), KNOWN_USB_PRINTER_IDS.len());
    }

    #[test]
    fn rongta_ids_are_known() {
        for &(vid, pid) in RONGTA_USB_PRINTER_IDS {
            assert!(is_known_printer(vid, pid));
        }
    }

    #[test]
    fn usb_ids_parse_strictly() {
        assert_eq!(parse_usb_id("0FE6:8800"), Ok((0x0FE6, 0x8800)));
        assert_eq!(parse_usb_id("0fe6:8800"), Ok((0x0FE6, 0x8800)));
        assert_eq!(format_usb_id((0x0FE6, 0x8800)), "0FE6:8800");
        for bad in [
            "",
            "0FE6",
            "0FE6:880",
            "0FE6:88000",
            "0FE6-8800",
            " 0FE6:8800",
            "0FE6:8800 ",
            "0x0FE6:8800",
            "+FE6:8800",
            "0FE6:+800",
            "0FE6:880G",
            "0FE6::800",
            "0FE6:8800\0",
            "\u{FF10}FE6:8800",
            "0FE6\u{FF1A}8800",
        ] {
            assert!(parse_usb_id(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn opt_in_accepts_only_other_known_ids() {
        assert_eq!(parse_opt_in("04B8:0202"), Ok((0x04B8, 0x0202)));
        assert_eq!(parse_opt_in("0fe6:8800"), Ok((0x0FE6, 0x8800)));
        // Rongta's own ID needs no opt-in.
        assert!(parse_opt_in("0FE6:811E").is_err());
        // Not a receipt printer ID this driver knows.
        assert!(parse_opt_in("1234:5678").is_err());
        assert!(parse_opt_in("04B8 0202").is_err());
    }

    #[test]
    fn stored_list_ignores_bad_entries() {
        let ids = opt_in_ids([
            "04B8:0202",
            "",
            "garbage",
            "1234:5678",
            "0FE6:811E",
            "04b8:0202",
            "0A5F:00DC",
        ]);
        assert_eq!(ids, vec![(0x04B8, 0x0202), (0x0A5F, 0x00DC)]);
        assert!(opt_in_ids(std::iter::repeat("04B8:0202").take(10_000)).len() == 1);
    }

    #[test]
    fn only_rongta_ids_are_handled_by_default() {
        assert!(is_handled(0x0FE6, 0x811E, &[]));
        assert!(!is_handled(0x04B8, 0x0202, &[]));
        assert!(!is_handled(0x0FE6, 0x8800, &[]));
        assert!(is_handled(0x04B8, 0x0202, &[(0x04B8, 0x0202)]));
        // An unknown ID stays unhandled even if a list holds it.
        assert!(!is_handled(0x1234, 0x5678, &[(0x1234, 0x5678)]));
    }

    #[test]
    fn only_known_ids_can_be_waiting_for_permission() {
        assert!(is_not_allowed_yet(0x0FE6, 0x8800, &[]));
        assert!(!is_not_allowed_yet(0x0FE6, 0x8800, &[(0x0FE6, 0x8800)]));
        assert!(!is_not_allowed_yet(0x0FE6, 0x811E, &[]));
        // Another printer cannot be allowed, so it is never named.
        assert!(!is_not_allowed_yet(0x1234, 0x5678, &[]));
        for &(vid, pid) in KNOWN_USB_PRINTER_IDS {
            assert_ne!(is_not_allowed_yet(vid, pid, &[]), is_handled(vid, pid, &[]));
        }
    }

    #[test]
    fn a_list_that_is_not_used_has_a_reason() {
        for error in [
            OptInError::Untrusted,
            OptInError::WrongType,
            OptInError::TooLarge,
            OptInError::Unreadable(5),
        ] {
            let text = error.to_string();
            let start = r"The list of allowed USB IDs in HKLM\SOFTWARE\wrongta is not used: ";
            assert!(text.starts_with(start) && text.len() > start.len(), "{text}");
            assert!(!text.contains("  ") && !text.contains('\n'), "{text}");
            let advice = error.advice();
            assert!(advice.contains("as an administrator") && advice.ends_with('.'), "{advice}");
            assert!(!advice.contains("  ") && !advice.contains('\n'), "{advice}");
        }
        assert!(OptInError::WrongType.advice().contains(OPT_IN_VALUE));
    }

    #[test]
    fn recognizes_recovered_ids() {
        assert!(is_known_printer(0x0DD4, 0x0285));
        assert!(is_known_printer(0x0FE6, 0x811E));
        assert!(!is_known_printer(0x1234, 0x5678));
    }

    #[test]
    fn only_the_rp332_is_automatic() {
        assert!(is_automatic(0x0FE6, 0x811E));
        assert!(!is_automatic(0x04B8, 0x0202));
        assert!(!is_automatic(0x0FE6, 0x8800));
        for &(vid, pid) in AUTOMATIC_USB_PRINTER_IDS {
            assert!(is_known_printer(vid, pid));
        }
    }
}
