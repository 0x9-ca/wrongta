//! The check of raw data before it goes to a printer.

use rongta_escpos::guard::{inspect, Class, Finding, Policy, Report};

use crate::ask::consent;
use crate::error::Outcome;
use crate::output::{detail, warning};
use crate::target::Target;

/// Most findings to print. A file that is no printer data has thousands.
const MOST: usize = 20;

/// Decide whether `data` may be sent to `target`. Data that would harm the
/// printer or swallow the next receipt is refused. Data that changes the
/// printer's settings or memory, or acts at once, needs `yes` (the option
/// `--yes`) or a "yes" on the terminal. Everything else only gives warnings.
///
/// Every command that sends data it did not build itself has to call this.
pub(crate) fn check_data(target: &Target, data: &[u8], yes: bool) -> Outcome {
    let report = usable(data)?;
    // Asked about first, the user would say yes and get the refusal then.
    let stored = report.has(Class::Configuration) || report.has(Class::NvWrite);
    if stored && matches!(target, Target::Host(_) | Target::Queue(_)) {
        let found = lines(&report, Policy::Confirm).join("\n");
        return Err(format!(
            "nothing was sent. Settings and logos stored in a printer can only be changed over \
             USB, and the data has:\n{found}"
        )
        .into());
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

/// [`check_data`] when nothing is sent: refuse what would be refused, and only
/// mention what would need a confirmation.
pub(crate) fn judge(data: &[u8]) -> Outcome {
    let report = usable(data)?;
    for finding in lines(&report, Policy::Confirm) {
        warning!("this would need a confirmation: {}", finding.trim_start());
    }
    Ok(())
}

/// Mention everything that [`check_data`] would ask about or refuse.
pub(crate) fn mention(data: &[u8]) {
    let report = inspect(data);
    for policy in [Policy::Refuse, Policy::Confirm, Policy::Warn] {
        for finding in lines(&report, policy) {
            warning!("{}", finding.trim_start());
        }
    }
}

/// The report about `data`, unless it must not be sent. Prints the warnings.
fn usable(data: &[u8]) -> Outcome<Report> {
    let report = inspect(data);
    if report.policy() == Policy::Refuse {
        let found = lines(&report, Policy::Refuse).join("\n");
        return Err(format!("nothing was sent, because the data has:\n{found}").into());
    }
    for finding in lines(&report, Policy::Warn) {
        warning!("{}", finding.trim_start());
    }
    Ok(report)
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
    use crate::select::Selector;

    const USB: Target = Target::Usb(Selector::Any);

    #[test]
    fn data_is_judged_before_it_is_sent() {
        let check_data = |data: &[u8], yes| super::check_data(&USB, data, yes);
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

    #[test]
    fn stored_settings_and_logos_are_changed_over_usb_only() {
        let address = "10.0.0.5".parse().unwrap();
        let logo = b"\x1cq\x01\x01\0\x01\0\0\0\0\0\0\0\0\0";
        for target in [Target::Host(&address), Target::Queue("Till")] {
            assert!(check_data(&target, b"\x1b@Hello\n", false).is_ok());
            for data in [&b"\x1f\x1b\x1f\x53\x01"[..], logo] {
                let failure = check_data(&target, data, true).unwrap_err();
                assert!(failure.message.contains("only be changed over USB"), "{failure}");
            }
            // Clearing the buffer changes nothing that stays.
            assert!(check_data(&target, b"\x10\x05\x02", true).is_ok());
        }
    }

    #[test]
    fn a_dry_run_refuses_the_same_data_and_asks_nothing() {
        assert!(judge(b"Hello\n").is_ok());
        assert!(judge(b"\x1f\x1b\x1f\x53\x01").is_ok());
        assert!(judge(b"\x1f\x77\x01").is_err());
    }
}
