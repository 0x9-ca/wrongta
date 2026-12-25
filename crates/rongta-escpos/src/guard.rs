//! Check a byte stream before it is sent: what in it could do lasting harm?
//!
//! [`inspect`] decodes the whole stream, so it finds a command wherever it
//! starts and does not mistake pixels or barcode data for one. That is the
//! difference to [`crate::rp332::check_frame`], which looks at the first two
//! bytes only and is meant for single frames.
//!
//! ```
//! use rongta_escpos::guard::{inspect, Policy};
//!
//! let report = inspect(b"\x1B@Hello\n\x1F\x77\x01");
//! assert_eq!(report.policy(), Policy::Refuse);
//! assert_eq!(report.findings()[0].offset, 8);
//! assert_eq!(inspect(b"\x1B@Hello\n").policy(), Policy::Send);
//! ```

use std::fmt;

use crate::decode::{decode, Command, Kind, RealTime};
use crate::rp332::FORBIDDEN_PREFIX;

/// Why a part of the stream deserves attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Class {
    /// `1F 77`: Wi-Fi or the 76 mm paper mode of other models. Must never
    /// reach an RP332.
    Forbidden,
    /// The stream ends inside a command. The printer waits for the rest and
    /// takes it from the next receipt.
    Unfinished,
    /// Changes the stored configuration: Rongta's `1F` frames, `GS ( E`,
    /// `GS ( F`. An unknown command that starts with `1F` counts as well.
    Configuration,
    /// Writes other non-volatile memory, such as the stored logos (`FS q`).
    /// It wears out, and what was stored before is lost.
    NvWrite,
    /// Executed at once, ahead of waiting data: `DLE DC4` (drawer pulse,
    /// power off, discard the buffer) and `DLE ENQ` (recovery).
    RealTime,
    /// Bytes inside an image or code that equal such a real-time command.
    /// Rongta's command set for the RP325 warns that a printer executes them
    /// even there. The RP332 did not when they were part of `FS q`, which is
    /// therefore not reported; other commands have not been tested.
    RealTimeInData,
    /// `ESC = 0`: the printer ignores everything after it, the next receipts
    /// included, until `ESC = 1` or until it is switched off and on.
    StopsListening,
    /// Not a known command. The printer may print its parameters as text.
    Unknown,
}

/// What to do with a stream, from harmless to not allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Policy {
    /// Nothing to report.
    Send,
    /// Send it, but mention the findings.
    Warn,
    /// Send it only after the user has seen the findings and agreed.
    Confirm,
    /// Do not send it.
    Refuse,
}

impl Class {
    /// Number of classes; `Unknown` is the last one.
    const COUNT: usize = Class::Unknown as usize + 1;

    /// What a finding of this class calls for.
    pub const fn policy(self) -> Policy {
        match self {
            Class::Forbidden | Class::Unfinished => Policy::Refuse,
            Class::Configuration | Class::NvWrite | Class::RealTime | Class::StopsListening => {
                Policy::Confirm
            }
            Class::RealTimeInData | Class::Unknown => Policy::Warn,
        }
    }

    /// Short label for a list of findings.
    pub const fn label(self) -> &'static str {
        match self {
            Class::Forbidden => "forbidden command",
            Class::Unfinished => "incomplete command",
            Class::Configuration => "changes printer settings",
            Class::NvWrite => "writes printer memory",
            Class::RealTime => "acts at once",
            Class::RealTimeInData => "image or code data that may act as a command",
            Class::StopsListening => "makes the printer ignore what follows",
            Class::Unknown => "unknown command",
        }
    }
}

/// One thing [`inspect`] noticed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub class: Class,
    /// Position of the first byte in the stream.
    pub offset: usize,
    /// The bytes and their meaning, for example
    /// `US b 68 1: CHANGES THE PRINTER'S SETTINGS: DHCP`.
    pub detail: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at byte {}: {}",
            self.class.label(),
            self.offset,
            self.detail
        )
    }
}

/// Largest number of findings a [`Report`] keeps for each class. A file that
/// is no printer data at all would otherwise fill the memory with them.
pub const MAX_FINDINGS_PER_CLASS: usize = 100;

/// Result of [`inspect`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    findings: Vec<Finding>,
    /// Number of findings per class, the ones not kept included.
    counts: [usize; Class::COUNT],
}

impl Report {
    /// The findings in stream order.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Findings beyond [`MAX_FINDINGS_PER_CLASS`], which are only counted.
    pub fn omitted(&self) -> usize {
        self.counts.iter().sum::<usize>() - self.findings.len()
    }

    /// The strictest policy of all findings.
    pub fn policy(&self) -> Policy {
        self.findings
            .iter()
            .map(|f| f.class.policy())
            .max()
            .unwrap_or(Policy::Send)
    }

    /// True if the stream has a finding of this class.
    pub fn has(&self, class: Class) -> bool {
        self.findings.iter().any(|f| f.class == class)
    }

    /// True if the stream changes settings or logos that the printer keeps.
    /// That is allowed only over USB.
    pub fn changes_stored_data(&self) -> bool {
        self.has(Class::Configuration) || self.has(Class::NvWrite)
    }

    /// The findings that call for this policy.
    pub fn with_policy(&self, policy: Policy) -> impl Iterator<Item = &Finding> {
        self.findings
            .iter()
            .filter(move |f| f.class.policy() == policy)
    }

    fn add(&mut self, class: Class, offset: usize, detail: String) {
        let count = &mut self.counts[class as usize];
        *count += 1;
        if *count <= MAX_FINDINGS_PER_CLASS {
            self.findings.push(Finding {
                class,
                offset,
                detail,
            });
        }
    }
}

/// Look through a whole stream.
pub fn inspect(data: &[u8]) -> Report {
    let mut report = Report::default();
    for command in decode(data) {
        if let Some(class) = classify(&command) {
            let detail = format!("{}: {}", command.notation(), command.describe());
            report.add(class, command.offset, detail);
        }
        inspect_parameters(data, &command, &mut report);
    }
    report
}

/// The class of a command by itself, or `None` if it is an ordinary one.
pub fn classify(command: &Command<'_>) -> Option<Class> {
    match command.kind {
        Kind::Forbidden => Some(Class::Forbidden),
        Kind::Truncated { .. } => Some(Class::Unfinished),
        Kind::Setup(_) => Some(Class::Configuration),
        Kind::DefineLogos { .. } | Kind::NvWrite(_) => Some(Class::NvWrite),
        // Asking for a status changes nothing.
        Kind::RealTime(RealTime::SendStatus) => None,
        Kind::RealTime(_) => Some(Class::RealTime),
        Kind::Listening(false) => Some(Class::StopsListening),
        Kind::Unknown if command.bytes[0] == FORBIDDEN_PREFIX[0] => Some(Class::Configuration),
        Kind::Unknown => Some(Class::Unknown),
        _ => None,
    }
}

/// Look inside a command for bytes the printer might not take as data.
fn inspect_parameters(data: &[u8], command: &Command<'_>, report: &mut Report) {
    match command.kind {
        // `1F 77` in these is data: the RP332 knows the command and its
        // length, or it is one of Rongta's own frames (an address can hold
        // 31.119).
        Kind::Raster { .. }
        | Kind::ColumnBitmap { .. }
        | Kind::DefineLogos { .. }
        | Kind::Barcode { .. }
        | Kind::Symbol { .. }
        | Kind::MatrixCode { .. }
        | Kind::Setup(_) => {}
        // Already reported, and none of it is certain to be data.
        Kind::Forbidden => return,
        // A printer that does not know a command reads on after its first
        // bytes, and then `1F 77` in its data starts a command. An
        // unfinished command may turn out not to be one either.
        _ => {
            // In `1D 45 1F 77` the last byte is the text "w" only for a printer
            // that knows `GS E`. Rongta's manuals do not have all of these.
            let uncertain = matches!(
                command.kind,
                Kind::Unknown
                    | Kind::Other(_)
                    | Kind::ReverseLines(_)
                    | Kind::ReverseDots(_)
                    | Kind::Smoothing(_)
                    | Kind::Graphics { .. }
                    | Kind::NvWrite(_)
            );
            let end = command.offset + command.bytes.len() + usize::from(uncertain);
            let inside = data[command.offset..end.min(data.len())]
                .windows(2)
                .position(|w| w == FORBIDDEN_PREFIX);
            if let Some(at) = inside {
                report.add(
                    Class::Forbidden,
                    command.offset + at,
                    format!(
                        "1F 77 inside {}, which the RP332 may not know",
                        command.notation()
                    ),
                );
            }
        }
    }
    // An RP332 stored a logo with such bytes unharmed, see docs/design.md.
    if matches!(command.kind, Kind::RealTime(_) | Kind::DefineLogos { .. }) {
        return;
    }
    let mut at = 0;
    while let Some(next) = command.bytes[at..].iter().position(|b| *b == crate::DLE) {
        at += next;
        match RealTime::parse(&command.bytes[at..]) {
            // `10 05 01` is too common in pixels to be worth a warning, and
            // recovery does nothing while the printer is well.
            Some((len, RealTime::Recover(_))) => at += len,
            Some((len, what)) => {
                report.add(
                    Class::RealTimeInData,
                    command.offset + at,
                    format!("{} inside {}", what.describe(), command.notation()),
                );
                at += len;
            }
            None => at += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::{self, Rng};
    use crate::{rp332, Align, CutMode, EscPos, QrErrorCorrection};

    fn classes(data: &[u8]) -> Vec<Class> {
        inspect(data).findings().iter().map(|f| f.class).collect()
    }

    #[test]
    fn an_ordinary_receipt_is_clean() {
        let mut p = EscPos::new();
        p.init().align(Align::Center).line("Total 5.00");
        p.qr(b"https://example.com", 4, QrErrorCorrection::Medium)
            .unwrap();
        // Pixels that equal the forbidden prefix are pixels.
        p.raster(2, 2, &[0x1F, 0x77, 0x1F, 0x77]).unwrap();
        p.status_request(1).feed_and_cut(CutMode::Partial, 0);
        p.kick_drawer(2, 25, 255).buzzer(1, 2);
        let report = inspect(p.as_bytes());
        assert_eq!(report, Report::default());
        assert_eq!(report.policy(), Policy::Send);
    }

    #[test]
    fn the_forbidden_command_is_found_behind_others() {
        // `check_frame` lets all but the first of these through.
        for (data, offset) in [
            (&b"\x1F\x77\x01"[..], 0),
            (b"\x1B@\x1F\x77\x01", 2),
            (b"Hello\n\x1F\x77", 6),
            (b"\x1F\x1B\x1F\x77", 2),
            (b"\x1D\x1F\x77", 1),
            (b"\x1B~\x1F\x77", 2),
        ] {
            let report = inspect(data);
            assert_eq!(report.policy(), Policy::Refuse, "{data:02X?}");
            let found = report
                .findings()
                .iter()
                .find(|f| f.class == Class::Forbidden)
                .unwrap();
            assert_eq!(found.offset, offset, "{data:02X?}");
        }
    }

    #[test]
    fn the_forbidden_command_is_found_in_data_the_printer_may_not_skip() {
        // GS ( Z is no Rongta command: a printer may print on after it.
        let report = inspect(b"\x1D(Z\x03\0\x1F\x77\x01");
        assert_eq!(report.findings()[0].class, Class::Forbidden);
        assert_eq!(report.findings()[0].offset, 5);
        // The last parameter of a command the RP332 may not know, and what
        // follows as text if it does.
        for unsure in [
            &b"\x1DE\x1Fw\x01"[..],
            b"\x1Db\x1Fw",
            b"\x1BK\x1Fw",
            b"\x1DV\x1Fw",
        ] {
            let report = inspect(unsure);
            let refused: Vec<_> = report.with_policy(Policy::Refuse).collect();
            assert_eq!(refused.len(), 1, "{unsure:02X?}");
            assert_eq!(refused[0].offset, 2);
        }
        // Feeding 31 dots before a word with w is an ordinary receipt.
        assert_eq!(inspect(b"\x1BJ\x1Fwelcome\n").policy(), Policy::Send);
        // The same in an unfinished image.
        let report = inspect(b"\x1Dv0\0\x48\0\x18\0\0\x1F\x77");
        assert!(report.has(Class::Forbidden) && report.has(Class::Unfinished));
        // An address that starts with 31.119 is fine in its own frame.
        let [_, frame] =
            rp332::ethernet_static([31, 119, 0, 5], [255, 255, 0, 0], [31, 119, 0, 1]).unwrap();
        assert!(!inspect(&frame).has(Class::Forbidden));
    }

    #[test]
    fn configuration_needs_a_confirmation() {
        let frames = [
            rp332::black_mark(true),
            rp332::black_mark_cut_offset(3).unwrap(),
            rp332::paper_save(&rp332::PaperSave::default()).unwrap(),
            rp332::print_width_mode(58).unwrap(),
            rp332::ethernet_dhcp(true),
            rp332::ethernet_mac([2, 0, 0, 0, 0, 1]).unwrap(),
            rp332::alarm_beep(true),
            // Unknown, but the introducer is used for nothing else.
            vec![0x1F, 0x55, 0x01],
        ];
        for frame in frames {
            let mut data = b"\x1B@Hi\n".to_vec();
            data.extend_from_slice(&frame);
            let report = inspect(&data);
            assert_eq!(report.policy(), Policy::Confirm, "{frame:02X?}");
            assert!(report.findings().iter().all(|f| f.offset >= 5));
            assert!(classes(&data).iter().all(|c| *c == Class::Configuration));
        }
        // Reading the cutter counter changes nothing.
        assert_eq!(
            inspect(&rp332::cutter_counter_query()).policy(),
            Policy::Send
        );
    }

    #[test]
    fn memory_writes_and_real_time_commands() {
        assert_eq!(classes(&rp332::nv_logo_clear()), [Class::NvWrite]);
        assert_eq!(classes(b"\x1D(L\x02\x000A"), [Class::NvWrite]);
        assert_eq!(classes(b"\x1Cg1\0\0\0\0\0\x01\0a"), [Class::NvWrite]);
        for data in [
            &b"\x10\x14\x02\x01\x08"[..],
            b"\x10\x14\x01\x00\x01",
            b"\x10\x14\x08\x01\x03\x14\x01\x06\x02\x08",
            b"\x10\x05\x02",
        ] {
            let report = inspect(data);
            assert_eq!(classes(data), [Class::RealTime]);
            assert_eq!(report.policy(), Policy::Confirm);
        }
        assert!(inspect(b"\x10\x14\x02\x01\x08").findings()[0]
            .to_string()
            .contains("switch the printer off"));
        assert_eq!(classes(b"\x1B=\x00Hello\n"), [Class::StopsListening]);
        assert_eq!(inspect(b"\x1B=\x01Hello\n").policy(), Policy::Send);
    }

    #[test]
    fn real_time_bytes_in_pixels_are_mentioned() {
        let mut p = EscPos::new();
        p.raster(5, 1, &[0x10, 0x14, 0x01, 0x00, 0x01]).unwrap();
        let report = inspect(p.as_bytes());
        assert_eq!(report.policy(), Policy::Warn);
        assert_eq!(report.findings()[0].class, Class::RealTimeInData);
        assert_eq!(report.findings()[0].offset, 8);
        // A pulse time of 0 or a different pin is no valid command.
        let mut p = EscPos::new();
        p.raster(5, 1, &[0x10, 0x14, 0x01, 0x02, 0x01]).unwrap();
        assert_eq!(inspect(p.as_bytes()).policy(), Policy::Send);
    }

    #[test]
    fn an_unfinished_command_is_refused() {
        assert_eq!(classes(b"Hello\x1Dv0\0\x01\0\x02\0a"), [Class::Unfinished]);
        assert_eq!(classes(b"Hello\n\x1B"), [Class::Unfinished]);
        assert_eq!(inspect(b"\x1BJ").policy(), Policy::Refuse);
    }

    #[test]
    fn unknown_commands_only_warn() {
        let report = inspect(b"\x1B~\x1B@");
        assert_eq!(report.policy(), Policy::Warn);
        assert_eq!(report.with_policy(Policy::Warn).count(), 1);
        assert_eq!(report.with_policy(Policy::Refuse).count(), 0);
    }

    #[test]
    fn long_lists_are_cut_per_class() {
        let mut data = b"\x1B~".repeat(5000);
        data.extend_from_slice(b"\x1F\x77");
        let report = inspect(&data);
        assert_eq!(report.findings().len(), MAX_FINDINGS_PER_CLASS + 1);
        assert_eq!(report.omitted(), 5000 - MAX_FINDINGS_PER_CLASS);
        assert_eq!(report.policy(), Policy::Refuse);
    }

    #[test]
    fn random_input() {
        let mut rng = Rng::new(0x5EED_0002);
        for _ in 0..40_000 {
            let data = fuzz::escpos(&mut rng, 160);
            let report = inspect(&data);
            for f in report.findings() {
                assert!(f.offset < data.len());
                if f.class == Class::Forbidden {
                    assert_eq!(data[f.offset..f.offset + 2], FORBIDDEN_PREFIX);
                }
            }
            // No stream passes with 1F 77 at the start of a command.
            for c in decode(&data) {
                if c.bytes.starts_with(&FORBIDDEN_PREFIX) {
                    assert_eq!(report.policy(), Policy::Refuse);
                }
            }
        }
    }
}
