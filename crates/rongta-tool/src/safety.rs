//! The check of raw data before it goes to a printer.

use rongta_escpos::guard::{inspect, Finding, Policy, Report};

use crate::ask::consent;
use crate::error::Outcome;
use crate::output::{detail, warning};

/// Most findings to print. A file that is no printer data has thousands.
const MOST: usize = 20;

/// Decide whether `data` may be sent. Data that would harm the printer or
/// swallow the next receipt is refused. Data that changes the printer's
/// settings or memory, or acts at once, needs `yes` (the option `--yes`) or a
/// "yes" on the terminal. Everything else only gives warnings.
///
/// Every command that sends data it did not build itself has to call this.
pub(crate) fn check_data(data: &[u8], yes: bool) -> Outcome {
    let report = inspect(data);
    if report.policy() == Policy::Refuse {
        let found = lines(&report, Policy::Refuse).join("\n");
        return Err(format!("nothing was sent, because the data has:\n{found}").into());
    }
    for finding in lines(&report, Policy::Warn) {
        warning!("{}", finding.trim_start());
    }
    let asks = lines(&report, Policy::Confirm);
    if asks.is_empty() {
        return Ok(());
    }
    detail!("The data has commands that change the printer or act at once:");
    for finding in &asks {
        detail!("{finding}");
    }
    consent("Send it all the same? [y/N] ", yes)
}

fn lines(report: &Report, policy: Policy) -> Vec<String> {
    let found: Vec<&Finding> = report.with_policy(policy).collect();
    let mut lines: Vec<String> = found.iter().take(MOST).map(|f| format!("  {f}")).collect();
    if found.len() > MOST {
        lines.push(format!("  and {} more", found.len() - MOST));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    #[test]
    fn data_is_judged_before_it_is_sent() {
        assert!(check_data(b"\x1b@Hello\n", false).is_ok());
        // An unknown command only gives a warning.
        assert!(check_data(b"\x1b\xffHello\n", false).is_ok());
        // Forbidden anywhere, and never confirmed away.
        for data in [
            &b"\x1f\x77\x01"[..],
            b"Hello\n\x1f\x77\x01",
            b"\x1dv0\0\x30\0\x10\0",
        ] {
            for yes in [false, true] {
                let failure = check_data(data, yes).unwrap_err();
                assert!(failure.message.contains("nothing was sent"), "{failure}");
            }
        }
        // Rongta's configuration frames and the stored logos need consent.
        let logo = b"\x1cq\x01\x01\0\x01\0\0\0\0\0\0\0\0\0";
        for data in [&b"Hello\n\x1f\x1b\x1f\x53\x01"[..], logo] {
            assert_eq!(check_data(data, false).unwrap_err().kind, Kind::Usage);
            assert!(check_data(data, true).is_ok(), "{data:x?}");
        }
    }
}
