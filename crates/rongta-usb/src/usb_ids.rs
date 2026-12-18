//! USB VID/PID pairs recognized as receipt printers.
//!
//! 33 entries: the 32 recovered from the string/pointer table in the
//! original `ToolUseDll.dll` (data at VA 0x1000c028), plus `0DD4:F10D`,
//! which the ARM64 build of the original `RongtaUSBMon.dll` additionally
//! recognizes. The list covers Rongta's own IDs and some IDs of other
//! vendors' devices (for example `04B8:0202`, `0A5F:00DC`).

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

/// Returns true when the VID/PID pair is in the known-printer table.
pub fn is_known_printer(vid: u16, pid: u16) -> bool {
    KNOWN_USB_PRINTER_IDS.contains(&(vid, pid))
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
    fn recognizes_recovered_ids() {
        assert!(is_known_printer(0x0DD4, 0x0285));
        assert!(is_known_printer(0x0FE6, 0x811E));
        assert!(!is_known_printer(0x1234, 0x5678));
    }
}
