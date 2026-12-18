//! Printer status decoding.
//!
//! Receipt printers answer status requests with one status byte each:
//!
//! * `DLE EOT 1` - printer status
//! * `DLE EOT 2` - offline status
//! * `DLE EOT 3` - error status
//! * `DLE EOT 4` - paper sensor status
//!
//! The bit meanings follow the ESC/POS specification as implemented by
//! Rongta's 58/76/80 mm printers (see the original `PrinterTool` state page).

/// Status from `DLE EOT 1`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrinterStatus {
    pub online: bool,
    /// Waiting for error recovery.
    pub waiting_recovery: bool,
    /// Paper feed button is pressed.
    pub feed_button: bool,
}

/// Status from `DLE EOT 2`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OfflineStatus {
    pub cover_open: bool,
    pub feeding_by_button: bool,
    pub paper_end: bool,
    pub error: bool,
}

/// Status from `DLE EOT 3`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ErrorStatus {
    pub cutter_error: bool,
    pub unrecoverable: bool,
    pub auto_recoverable: bool,
    pub recoverable: bool,
}

/// Status from `DLE EOT 4`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaperStatus {
    pub near_end: bool,
    pub paper_end: bool,
}

impl PrinterStatus {
    /// Decode `DLE EOT 1`.
    pub fn from_byte(b: u8) -> Self {
        PrinterStatus {
            online: b & 0b0000_1000 != 0,
            waiting_recovery: b & 0b0010_0000 != 0,
            feed_button: b & 0b0100_0000 != 0,
        }
    }
}

impl OfflineStatus {
    /// Decode `DLE EOT 2`.
    pub fn from_byte(b: u8) -> Self {
        OfflineStatus {
            cover_open: b & 0b0000_0100 != 0,
            feeding_by_button: b & 0b0000_1000 != 0,
            paper_end: b & 0b0001_0000 != 0,
            error: b & 0b0010_0000 != 0,
        }
    }
}

impl ErrorStatus {
    /// Decode `DLE EOT 3`.
    pub fn from_byte(b: u8) -> Self {
        ErrorStatus {
            cutter_error: b & 0b0000_0100 != 0,
            unrecoverable: b & 0b0000_1000 != 0,
            auto_recoverable: b & 0b0001_0000 != 0,
            recoverable: b & 0b0010_0000 != 0,
        }
    }
}

impl PaperStatus {
    /// Decode `DLE EOT 4`.
    pub fn from_byte(b: u8) -> Self {
        PaperStatus {
            near_end: b & 0b0000_1100 != 0,
            paper_end: b & 0b0110_0000 != 0,
        }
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
    /// One-line human-readable summary.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        parts.push(if self.printer.online { "online" } else { "offline" });
        if self.offline.cover_open {
            parts.push("cover open");
        }
        if self.paper.paper_end {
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

    #[test]
    fn online_status() {
        let s = PrinterStatus::from_byte(0b0001_1000);
        assert!(s.online);
        assert!(!s.waiting_recovery);
    }

    #[test]
    fn paper_out() {
        let p = PaperStatus::from_byte(0b0110_0000);
        assert!(p.paper_end);
    }

    #[test]
    fn cover_open() {
        let o = OfflineStatus::from_byte(0b0000_0100);
        assert!(o.cover_open);
        assert!(!o.paper_end);
    }

    #[test]
    fn summary_mentions_error() {
        let report = StatusReport {
            printer: PrinterStatus::from_byte(0x18),
            offline: OfflineStatus::default(),
            error: ErrorStatus::from_byte(0b0000_0100),
            paper: PaperStatus::default(),
        };
        assert!(report.summary().contains("cutter error"));
    }
}
