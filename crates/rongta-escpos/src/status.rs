//! Printer status decoding.
//!
//! Receipt printers answer real-time status requests with one byte each:
//!
//! * `DLE EOT 1` - printer status
//! * `DLE EOT 2` - offline cause
//! * `DLE EOT 3` - error cause
//! * `DLE EOT 4` - continuous paper sensor status
//!
//! The bit layout follows the ESC/POS specification. In every answer bit 0
//! and bit 7 are fixed to 0 and bits 1 and 4 are fixed to 1, so an idle,
//! healthy printer typically answers `0x12` to all four requests. That is
//! not guaranteed for `DLE EOT 1`, whose bit 2 follows the drawer-kick
//! connector (pin 3), so a healthy printer can answer `0x16` there. A byte that does not
//! have that fixed pattern is not a status answer (for example a stray byte
//! from an earlier command); use the `parse` constructors to reject it.
//!
//! | n | bit 2 | bit 3 | bit 5 | bit 6 |
//! |---|-------|-------|-------|-------|
//! | 1 | drawer connector pin 3 high | offline | waiting for online recovery | feed button pressed |
//! | 2 | cover open | paper fed by feed button | printing stopped: paper end | error occurred |
//! | 3 | recoverable error (model specific) | autocutter error | unrecoverable error | auto-recoverable error |
//! | 4 | roll paper near end (bits 2-3) | | roll paper end (bits 5-6) | |

/// Mask of the bits that have a fixed value in every `DLE EOT` answer.
const FIXED_MASK: u8 = 0b1001_0011;
/// Expected value of the fixed bits (bit 1 and bit 4 set, bit 0 and 7 clear).
const FIXED_VALUE: u8 = 0b0001_0010;

const BIT2: u8 = 0b0000_0100;
const BIT3: u8 = 0b0000_1000;
const BIT5: u8 = 0b0010_0000;
const BIT6: u8 = 0b0100_0000;

/// True when `b` has the fixed bit pattern of a `DLE EOT` status answer.
pub fn is_status_byte(b: u8) -> bool {
    b & FIXED_MASK == FIXED_VALUE
}

/// Status from `DLE EOT 1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrinterStatus {
    pub online: bool,
    /// Drawer kick-out connector pin 3 is high (meaning depends on the drawer).
    pub drawer_pin3_high: bool,
    /// Waiting for online recovery.
    pub waiting_recovery: bool,
    /// Paper feed button is pressed.
    pub feed_button: bool,
}

/// Status from `DLE EOT 2`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfflineStatus {
    pub cover_open: bool,
    pub feeding_by_button: bool,
    /// Printing stopped because the paper ran out.
    pub paper_end: bool,
    pub error: bool,
}

/// Status from `DLE EOT 3`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErrorStatus {
    /// Bit 2: reported by some models as a recoverable (mechanical) error;
    /// reserved and always 0 on printers that follow the generic layout.
    pub recoverable: bool,
    pub cutter_error: bool,
    pub unrecoverable: bool,
    pub auto_recoverable: bool,
}

/// Status from `DLE EOT 4`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaperStatus {
    pub near_end: bool,
    pub paper_end: bool,
}

impl PrinterStatus {
    /// Decode `DLE EOT 1` without checking the fixed bits.
    pub fn from_byte(b: u8) -> Self {
        PrinterStatus {
            online: b & BIT3 == 0,
            drawer_pin3_high: b & BIT2 != 0,
            waiting_recovery: b & BIT5 != 0,
            feed_button: b & BIT6 != 0,
        }
    }

    /// Decode `DLE EOT 1`, rejecting bytes that are not a status answer.
    pub fn parse(b: u8) -> Option<Self> {
        is_status_byte(b).then(|| Self::from_byte(b))
    }
}

impl OfflineStatus {
    /// Decode `DLE EOT 2` without checking the fixed bits.
    pub fn from_byte(b: u8) -> Self {
        OfflineStatus {
            cover_open: b & BIT2 != 0,
            feeding_by_button: b & BIT3 != 0,
            paper_end: b & BIT5 != 0,
            error: b & BIT6 != 0,
        }
    }

    /// Decode `DLE EOT 2`, rejecting bytes that are not a status answer.
    pub fn parse(b: u8) -> Option<Self> {
        is_status_byte(b).then(|| Self::from_byte(b))
    }
}

impl ErrorStatus {
    /// Decode `DLE EOT 3` without checking the fixed bits.
    pub fn from_byte(b: u8) -> Self {
        ErrorStatus {
            recoverable: b & BIT2 != 0,
            cutter_error: b & BIT3 != 0,
            unrecoverable: b & BIT5 != 0,
            auto_recoverable: b & BIT6 != 0,
        }
    }

    /// Decode `DLE EOT 3`, rejecting bytes that are not a status answer.
    pub fn parse(b: u8) -> Option<Self> {
        is_status_byte(b).then(|| Self::from_byte(b))
    }
}

impl PaperStatus {
    /// Decode `DLE EOT 4` without checking the fixed bits.
    ///
    /// The specification reports each sensor on two bits (`0b11` = triggered);
    /// either bit is accepted because some models only set one of them.
    pub fn from_byte(b: u8) -> Self {
        PaperStatus {
            near_end: b & (BIT2 | BIT3) != 0,
            paper_end: b & (BIT5 | BIT6) != 0,
        }
    }

    /// Decode `DLE EOT 4`, rejecting bytes that are not a status answer.
    pub fn parse(b: u8) -> Option<Self> {
        is_status_byte(b).then(|| Self::from_byte(b))
    }
}

/// Aggregate status answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusReport {
    pub printer: PrinterStatus,
    pub offline: OfflineStatus,
    pub error: ErrorStatus,
    pub paper: PaperStatus,
}

impl StatusReport {
    /// Whether a sensor reports it or the printer has stopped because of it.
    pub fn paper_out(&self) -> bool {
        self.paper.paper_end || self.offline.paper_end
    }

    /// One-line human-readable summary.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        parts.push(if self.printer.online {
            "online"
        } else {
            "offline"
        });
        if self.offline.cover_open {
            parts.push("cover open");
        }
        if self.paper_out() {
            parts.push("paper out");
        } else if self.paper.near_end {
            parts.push("paper near end");
        }
        if self.error.cutter_error {
            parts.push("cutter error");
        }
        if self.error.unrecoverable {
            parts.push("unrecoverable error");
        } else if self.error.auto_recoverable {
            parts.push("auto-recoverable error");
        } else if self.error.recoverable {
            parts.push("recoverable error");
        } else if self.offline.error && !self.error.cutter_error {
            // Only when no cause above explains it.
            parts.push("error");
        }
        if self.offline.feeding_by_button || self.printer.feed_button {
            parts.push("feed button pressed");
        }
        if self.printer.waiting_recovery {
            parts.push("waiting for recovery");
        }
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What an idle printer with paper answers to every `DLE EOT n`.
    const HEALTHY: u8 = 0x12;

    #[test]
    fn healthy_printer_is_online_without_errors() {
        let report = StatusReport {
            printer: PrinterStatus::parse(HEALTHY).unwrap(),
            offline: OfflineStatus::parse(HEALTHY).unwrap(),
            error: ErrorStatus::parse(HEALTHY).unwrap(),
            paper: PaperStatus::parse(HEALTHY).unwrap(),
        };
        assert!(report.printer.online);
        assert_eq!(report.offline, OfflineStatus::default());
        assert_eq!(report.error, ErrorStatus::default());
        assert_eq!(report.paper, PaperStatus::default());
        assert_eq!(report.summary(), "online");
    }

    #[test]
    fn offline_bit_means_offline() {
        // 0x1A = fixed bits + bit 3.
        let s = PrinterStatus::parse(0x1A).unwrap();
        assert!(!s.online);
        assert!(!s.waiting_recovery);
        let s = PrinterStatus::parse(0x12 | 0x20 | 0x40 | 0x04).unwrap();
        assert!(s.online && s.waiting_recovery && s.feed_button && s.drawer_pin3_high);
    }

    #[test]
    fn offline_causes() {
        // Cover open.
        let o = OfflineStatus::parse(0x16).unwrap();
        assert!(o.cover_open && !o.paper_end && !o.error && !o.feeding_by_button);
        // Paper end stop + error (0x72 = 0x12 | bit 5 | bit 6).
        let o = OfflineStatus::parse(0x72).unwrap();
        assert!(o.paper_end && o.error && !o.cover_open);
        // Feed button.
        assert!(OfflineStatus::parse(0x1A).unwrap().feeding_by_button);
    }

    #[test]
    fn error_causes() {
        let e = ErrorStatus::parse(0x1A).unwrap();
        assert!(e.cutter_error && !e.unrecoverable && !e.auto_recoverable);
        let e = ErrorStatus::parse(0x32).unwrap();
        assert!(e.unrecoverable && !e.auto_recoverable);
        let e = ErrorStatus::parse(0x52).unwrap();
        assert!(e.auto_recoverable && !e.unrecoverable && !e.cutter_error);
    }

    #[test]
    fn paper_sensor() {
        let p = PaperStatus::parse(0x1E).unwrap();
        assert!(p.near_end && !p.paper_end);
        let p = PaperStatus::parse(0x72).unwrap();
        assert!(p.paper_end && !p.near_end);
        let p = PaperStatus::parse(0x7E).unwrap();
        assert!(p.paper_end && p.near_end);
    }

    #[test]
    fn rejects_bytes_without_fixed_pattern() {
        assert!(PrinterStatus::parse(0x00).is_none());
        assert!(PrinterStatus::parse(0x18).is_none()); // bit 1 missing
        assert!(OfflineStatus::parse(0x02).is_none()); // bit 4 missing
        assert!(ErrorStatus::parse(0x13).is_none()); // bit 0 set
        assert!(PaperStatus::parse(0x92).is_none()); // bit 7 set
        assert!(is_status_byte(HEALTHY));
    }

    #[test]
    fn summary_mentions_errors() {
        let report = StatusReport {
            printer: PrinterStatus::from_byte(0x1A),
            offline: OfflineStatus::from_byte(0x16),
            error: ErrorStatus::from_byte(0x1A),
            paper: PaperStatus::from_byte(0x72),
        };
        let s = report.summary();
        assert!(s.starts_with("offline"));
        assert!(s.contains("cover open"));
        assert!(s.contains("paper out"));
        assert!(s.contains("cutter error"));
    }

    #[test]
    fn summary_names_each_cause_once() {
        let summary = |answers: [u8; 4]| {
            StatusReport {
                printer: PrinterStatus::parse(answers[0]).unwrap(),
                offline: OfflineStatus::parse(answers[1]).unwrap(),
                error: ErrorStatus::parse(answers[2]).unwrap(),
                paper: PaperStatus::parse(answers[3]).unwrap(),
            }
            .summary()
        };
        // The two texts seen with an RP332.
        assert_eq!(summary([0x12, 0x12, 0x12, 0x12]), "online");
        assert_eq!(summary([0x1A, 0x32, 0x12, 0x72]), "offline, paper out");
        // A cutter fault also sets the general error bit.
        assert_eq!(summary([0x1A, 0x52, 0x1A, 0x12]), "offline, cutter error");
        assert_eq!(summary([0x1A, 0x52, 0x12, 0x12]), "offline, error");
        // The feed button is reported in either answer.
        assert_eq!(summary([0x5A, 0x12, 0x12, 0x12]), "offline, feed button pressed");
        assert_eq!(summary([0x1A, 0x1A, 0x12, 0x12]), "offline, feed button pressed");
    }
}
