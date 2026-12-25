//! Queue installation keeps existing queues on their current ports.

use crate::models::{identify_model, model_for_printer, unsupported_model, DriverVariant};
use rongta_usb::{is_valid_usb_port, UsbPrinter};

/// One existing print queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueInfo {
    pub name: String,
    /// Comma-separated port list, as the spooler reports it.
    pub ports: String,
    /// The queue uses one of the Rongta drivers.
    pub rongta: bool,
}

impl QueueInfo {
    /// The ports of the queue (empty entries skipped).
    pub fn port_list(&self) -> impl Iterator<Item = &str> {
        self.ports
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }

    /// True when the queue prints to `port`. Port names are compared
    /// case-insensitively, as the spooler and the registry do.
    pub fn uses_port(&self, port: &str) -> bool {
        self.port_list().any(|p| p.eq_ignore_ascii_case(port))
    }
}

/// True when the connected printers are no longer the `listed` ones: one was
/// added, removed or moved to another USB port, or reports another identity.
/// Queues created from the old list could then print to a port without a
/// printer. The order does not matter.
pub fn printers_changed(listed: &[UsbPrinter], now: &[UsbPrinter]) -> bool {
    listed.len() != now.len() || listed.iter().any(|printer| !now.contains(printer))
}

/// What to do for a printer being installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuePlan {
    Keep { queue: String },
    Create,
}

/// Keep the first Rongta queue that already prints to the assigned USB port.
pub fn plan_usb_queue(queues: &[QueueInfo], usb_port: &str) -> QueuePlan {
    match queues.iter().find(|q| q.rongta && q.uses_port(usb_port)) {
        Some(queue) => QueuePlan::Keep {
            queue: queue.name.clone(),
        },
        None => QueuePlan::Create,
    }
}

/// `PRINTER_STATUS_PAUSED`.
const STATUS_PAUSED: u32 = 0x1;
/// `PRINTER_STATUS_PENDING_DELETION`.
const STATUS_PENDING_DELETION: u32 = 0x4;
/// `PRINTER_ATTRIBUTE_TS`: Remote Desktop created the queue.
const ATTRIBUTE_TS: u32 = 0x8000;

/// Windows is deleting the queue. It takes no new jobs, and it disappears when
/// its last job is gone and no program has it open any more.
pub fn is_pending_deletion(status: u32) -> bool {
    status & STATUS_PENDING_DELETION != 0
}

/// The queue is the printer of a Remote Desktop client, not of this PC. Judged
/// by the `Attributes` of `PRINTER_INFO_2` or by the port, `TS` and a number.
pub fn is_redirected_queue(ports: &str, attributes: u32) -> bool {
    let ts_port = |port: &str| {
        port.get(..2).is_some_and(|start| start.eq_ignore_ascii_case("TS"))
            && port.len() > 2
            && port[2..].bytes().all(|b| b.is_ascii_digit())
    };
    attributes & ATTRIBUTE_TS != 0 || ports.split(',').any(|port| ts_port(port.trim()))
}

/// Why Windows refused to delete a queue, when its jobs are the reason. `code`
/// is the error of `DeletePrinter`; the documentation names access denied (5)
/// for a paused queue with jobs, which reads like missing rights.
pub fn delete_refused_by_jobs(queue: &str, code: u32, status: u32, jobs: u32) -> Option<String> {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_PRINTER_HAS_JOBS_QUEUED: u32 = 3009;
    if !matches!(code, ERROR_ACCESS_DENIED | ERROR_PRINTER_HAS_JOBS_QUEUED) || jobs == 0 {
        return None;
    }
    let paused = if status & STATUS_PAUSED != 0 {
        "is paused and "
    } else {
        ""
    };
    Some(format!(
        "Windows did not delete queue {queue:?}, because it {paused}holds {}. Cancel the jobs or \
         let them print, then try again. No job was cancelled.",
        jobs_text(jobs)
    ))
}

fn jobs_text(jobs: u32) -> String {
    match jobs {
        1 => "1 print job".to_string(),
        n => format!("{n} print jobs"),
    }
}

/// A queue that Windows has accepted for deletion but still lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingQueue {
    pub name: String,
    /// Print jobs still in the queue.
    pub jobs: u32,
}

impl PendingQueue {
    pub fn describe(&self) -> String {
        let reason = if self.jobs == 0 {
            "A program may still have it open".to_string()
        } else {
            format!(
                "It still holds {}. Cancel them in Windows if they cannot print",
                jobs_text(self.jobs)
            )
        };
        format!(
            "Windows is deleting queue {:?} but has not finished. {reason}. The queue takes no \
             new jobs.",
            self.name
        )
    }
}

/// What became of every Rongta queue that was to be removed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueRemovals {
    pub removed: Vec<String>,
    pub pending: Vec<PendingQueue>,
    /// Printers of Remote Desktop clients, which belong to other PCs.
    pub redirected: Vec<String>,
    /// One message for each queue that Windows did not delete.
    pub failed: Vec<String>,
}

impl QueueRemovals {
    /// No Rongta queue of this PC is left.
    pub fn complete(&self) -> bool {
        self.pending.is_empty() && self.failed.is_empty()
    }

    /// One line for each queue, the ones that need attention last.
    pub fn lines(&self) -> Vec<String> {
        let removed = self.removed.iter().map(|q| format!("removed queue {q}"));
        let redirected = self.redirected.iter().map(|q| {
            format!("left alone: {q} is the printer of a Remote Desktop client, not of this PC")
        });
        removed
            .chain(redirected)
            .chain(self.pending.iter().map(PendingQueue::describe))
            .chain(self.failed.iter().cloned())
            .collect()
    }
}

/// Each present USB printer contributes its port or None if Windows could
/// not identify it. A missing match therefore leaves the connection uncertain.
pub fn unmatched_usb_queues(
    queues: &[QueueInfo],
    printer_ports: &[Option<String>],
) -> Vec<QueueInfo> {
    queues
        .iter()
        .filter(|q| {
            q.rongta
                && is_valid_usb_port(&q.ports)
                && !printer_ports
                    .iter()
                    .flatten()
                    .any(|p| p.eq_ignore_ascii_case(&q.ports))
        })
        .cloned()
        .collect()
}

/// Check the current queue against the port recorded when the move was offered.
pub fn check_queue_move<'a>(
    queue: &QueueInfo,
    driver: &str,
    expected_port: &str,
    printer: &'a UsbPrinter,
    listed: bool,
) -> Result<&'a str, String> {
    if !queue.rongta {
        return Err("The queue does not use a Rongta driver.".into());
    }
    if !is_valid_usb_port(expected_port) || queue.ports != expected_port {
        return Err("The queue must print only to the expected USB port.".into());
    }
    if let Some(model) = unsupported_model(printer) {
        return Err(format!("No Rongta Receipt driver fits the {}.", model.name));
    }
    if driver != DriverVariant::for_model(&model_for_printer(printer)).name {
        return Err("The queue driver does not match the printer model.".into());
    }
    let port = printer
        .usb_port
        .as_deref()
        .filter(|p| is_valid_usb_port(p))
        .ok_or_else(|| "The printer has no valid USB port.".to_string())?;
    if port == expected_port {
        return Err("The queue already prints to this port.".into());
    }
    if !listed {
        return Err(format!("The Print Spooler does not list {port}."));
    }
    Ok(port)
}

/// How to change a queue's driver by hand.
const CHANGE_DRIVER: &str = "To change it, open the queue's Printer properties in Windows and \
    choose the driver on the Advanced page. `wrongta-tool install` adds all four drivers when no \
    printer is connected";

/// What to tell the user about a new queue whose printer is not a known model:
/// it got the 80 mm driver, which is only a guess.
pub fn unknown_model_warning(queue: &str, printer: &UsbPrinter) -> Option<String> {
    if identify_model(printer).is_some() {
        return None;
    }
    let reason = match printer.model.as_deref().map(str::trim) {
        Some(model) if !model.is_empty() => format!("The printer model {model:?} is unknown"),
        _ => "The printer did not report its model (it may still have been starting)".to_string(),
    };
    let driver = DriverVariant::for_model(&model_for_printer(printer)).name;
    Some(format!(
        "{reason}, so queue {queue:?} uses the driver {driver:?}. If receipts come out too wide \
         or too narrow, the printer needs another driver. {CHANGE_DRIVER}."
    ))
}

/// What to tell the user when the installer keeps a queue whose driver is made
/// for another printer than the one now on its port. Only for a printer whose
/// model is known: for any other the user may have chosen the driver.
pub fn kept_queue_driver_warning(
    queue: &str,
    driver: &str,
    printer: &UsbPrinter,
) -> Option<String> {
    let model = identify_model(printer)?;
    let expected = DriverVariant::for_model(model).name;
    (!driver.eq_ignore_ascii_case(expected)).then(|| {
        format!(
            "Queue {queue:?} uses the driver {driver:?}, but the printer on its port is a {} mm \
             printer with {} dpi, which needs {expected:?}. The queue was not changed. \
             {CHANGE_DRIVER}.",
            model.paper_width_mm, model.dpi
        )
    })
}

/// The Rongta queues that print to `printer`, found by the Windows USB port
/// behind it (`USB001`, ...), never by name: a queue renamed in Windows still
/// prints to the same port, so it is still found. Empty when Windows has not
/// given the printer a USB port. In the order Windows lists the queues.
pub fn queues_of_printer<'a>(queues: &'a [QueueInfo], printer: &UsbPrinter) -> Vec<&'a QueueInfo> {
    let Some(port) = printer
        .usb_port
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    else {
        return Vec::new();
    };
    queues
        .iter()
        .filter(|q| q.rongta && q.uses_port(port))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::Ieee1284Id;

    fn printer(serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("MFG:Rongta;SN:{s};")));
        UsbPrinter::new(
            format!(
                r"\\?\usb#vid_0dd4&pid_0285#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance.to_string(),
            0x0dd4,
            0x0285,
            id.as_ref(),
        )
    }

    #[test]
    fn a_moved_printer_changes_the_list() {
        let a = on_port(printer(Some("A"), "A"), Some("USB001"));
        let b = on_port(printer(Some("B"), "B"), Some("USB002"));
        let listed = [a.clone(), b.clone()];
        assert!(!printers_changed(&listed, &[b.clone(), a.clone()]));
        assert!(printers_changed(&listed, std::slice::from_ref(&a)));
        assert!(printers_changed(std::slice::from_ref(&a), &listed));
        let moved = on_port(b, Some("USB004"));
        assert!(printers_changed(&listed, &[a, moved]));
    }

    #[test]
    fn remote_desktop_printers_are_recognised() {
        assert!(is_redirected_queue("TS001", 0));
        assert!(is_redirected_queue("ts12", 0));
        assert!(is_redirected_queue("USB001", 0x8000 | 0x40));
        for port in ["USB001", "TS", "TSC printer", "TS001x", "LPT1:", "", "é1"] {
            assert!(!is_redirected_queue(port, 0x40), "{port}");
        }
    }

    #[test]
    fn jobs_are_named_as_the_reason_only_when_they_are() {
        let text = delete_refused_by_jobs("Bar", 5, 1, 2).unwrap();
        assert!(text.contains("is paused and holds 2 print jobs"), "{text}");
        let text = delete_refused_by_jobs("Bar", 3009, 0, 1).unwrap();
        assert!(text.contains("because it holds 1 print job."), "{text}");
        // Really no rights, or another error.
        assert_eq!(delete_refused_by_jobs("Bar", 5, 1, 0), None);
        assert_eq!(delete_refused_by_jobs("Bar", 1722, 1, 2), None);
    }

    #[test]
    fn a_dying_queue_is_not_reported_as_removed() {
        assert!(is_pending_deletion(0x4 | 0x1) && !is_pending_deletion(0x1));
        let mut removals = QueueRemovals {
            removed: vec!["Bar".into()],
            redirected: vec!["Till (redirected 2)".into()],
            ..QueueRemovals::default()
        };
        assert!(removals.complete());
        removals.pending.push(PendingQueue {
            name: "Kitchen".into(),
            jobs: 1,
        });
        assert!(!removals.complete());
        let lines = removals.lines();
        assert_eq!(lines[0], "removed queue Bar");
        assert!(lines[1].starts_with("left alone: Till"));
        assert!(lines[2].contains("has not finished. It still holds 1 print job."), "{lines:?}");
    }

    fn queue(name: &str, ports: &str, rongta: bool) -> QueueInfo {
        QueueInfo {
            name: name.into(),
            ports: ports.into(),
            rongta,
        }
    }

    fn on_port(mut p: UsbPrinter, usb_port: Option<&str>) -> UsbPrinter {
        p.usb_port = usb_port.map(str::to_string);
        p
    }

    #[test]
    fn a_renamed_queue_is_found_by_its_port() {
        let a = on_port(printer(Some("GD100000000000001"), "GD100000000000001"), Some("USB001"));
        let b = on_port(printer(Some("GD1000000000A0002"), "GD1000000000A0002"), Some("USB003"));
        let before = vec![
            queue("Rongta 80Series2 (ID-gd100000000000001)", "USB001", true),
            queue("Rongta 80Series2 (ID-gd1000000000a0002)", "USB003", true),
        ];
        let after = vec![
            queue("ReceiptPrinter_2", "USB003", true),
            queue("BackCounter", "usb001", true),
            queue("Office", "USB002", false),
        ];
        let names = |qs: &[QueueInfo], p: &UsbPrinter| -> Vec<String> {
            queues_of_printer(qs, p).iter().map(|q| q.name.clone()).collect()
        };
        assert_eq!(names(&before, &a), ["Rongta 80Series2 (ID-gd100000000000001)"]);
        assert_eq!(names(&after, &a), ["BackCounter"]);
        assert_eq!(names(&after, &b), ["ReceiptPrinter_2"]);
    }

    #[test]
    fn only_rongta_queues_on_the_printers_own_port_belong_to_it() {
        let a = on_port(printer(Some("S1"), "S1"), Some("USB001"));
        let queues = vec![
            queue("Other vendor", "USB001", false),
            queue("Rongta on USB0010", "USB0010", true),
            queue("Two ports", "LPT1:, USB001", true),
            queue("Second", "USB001", true),
        ];
        let names: Vec<&str> = queues_of_printer(&queues, &a).iter().map(|q| q.name.as_str()).collect();
        assert_eq!(names, ["Two ports", "Second"]);
        for none in [None, Some(""), Some("  ")] {
            assert!(queues_of_printer(&queues, &on_port(a.clone(), none)).is_empty());
        }
    }

    #[test]
    fn installation_keeps_only_a_matching_rongta_queue() {
        let queues = [
            queue("A", "RongtaUSB PORT:ID-1", true),
            queue("B", "usb001", true),
            queue("C", "USB002", false),
        ];
        assert_eq!(
            plan_usb_queue(&queues, "USB001"),
            QueuePlan::Keep { queue: "B".into() }
        );
        assert_eq!(plan_usb_queue(&queues, "USB002"), QueuePlan::Create);
    }

    #[test]
    fn unmatched_queues_require_one_valid_port_and_no_known_match() {
        let queues = [
            queue("A", "USB001", true),
            queue("B", "USB002", true),
            queue("C", "USB003", false),
            queue("D", "USB004,USB005", true),
            queue("E", "USB01", true),
            queue("F", "LPT1:", true),
            queue("G", "", true),
        ];
        let ports = [Some("usb002".to_string()), None];
        assert_eq!(unmatched_usb_queues(&queues, &ports), queues[..1]);
        assert_eq!(unmatched_usb_queues(&queues, &[]), queues[..2]);
    }

    fn with_model(model: &str) -> UsbPrinter {
        let id = Ieee1284Id::parse(&format!("MFG:Printer;MDL:{model};"));
        UsbPrinter::new(String::new(), "i".into(), 0x0fe6, 0x811e, Some(&id))
    }

    #[test]
    fn a_guessed_driver_is_reported_for_a_new_queue() {
        assert_eq!(unknown_model_warning("Q", &with_model("80Series2")), None);
        let text = unknown_model_warning("Q", &with_model("POS\u{202e}58")).unwrap();
        assert!(text.contains(r#"The printer model "POS\u{202e}58" is unknown"#), "{text}");
        assert!(text.contains(r#""Rongta Receipt 80mm""#), "{text}");
        let text = unknown_model_warning("Q", &printer(None, "i")).unwrap();
        assert!(text.contains("did not report its model"), "{text}");
    }

    #[test]
    fn a_kept_queue_with_another_printers_driver_is_reported() {
        let narrow = with_model("58Series2");
        assert_eq!(kept_queue_driver_warning("Q", "Rongta Receipt 58mm", &narrow), None);
        let text = kept_queue_driver_warning("Q", "Rongta Receipt 80mm", &narrow).unwrap();
        assert!(text.contains(r#"needs "Rongta Receipt 58mm""#), "{text}");
        // The user may have chosen the driver of an unknown printer.
        assert_eq!(kept_queue_driver_warning("Q", "Rongta Receipt 58mm", &with_model("X")), None);
    }

    #[test]
    fn no_queue_moves_to_an_impact_printer() {
        let p = on_port(with_model("RP76"), Some("USB002"));
        let q = queue("A", "USB001", true);
        let error = check_queue_move(&q, "Rongta Receipt 76mm", "USB001", &p, true).unwrap_err();
        assert!(error.contains("RP76"), "{error}");
    }

    #[test]
    fn move_requires_the_expected_queue_driver_and_ports() {
        let mut p = on_port(printer(None, "test"), Some("USB002"));
        let driver = DriverVariant::for_model(&model_for_printer(&p)).name;
        let other = crate::DRIVER_VARIANTS
            .iter()
            .find(|v| v.name != driver)
            .unwrap();
        let q = queue("A", "USB001", true);
        assert_eq!(
            check_queue_move(&q, driver, "USB001", &p, true),
            Ok("USB002")
        );
        let foreign = queue("A", "USB001", false);
        assert!(check_queue_move(&foreign, driver, "USB001", &p, true).is_err());
        assert!(check_queue_move(&q, other.name, "USB001", &p, true).is_err());
        assert!(check_queue_move(&q, driver, "USB003", &p, true).is_err());
        assert!(check_queue_move(&q, driver, "USB001", &p, false).is_err());
        for ports in ["USB001,USB003", "USB001,", "LPT1:", "USB01"] {
            let changed = queue("A", ports, true);
            assert!(check_queue_move(&changed, driver, "USB001", &p, true).is_err());
            assert!(check_queue_move(&changed, driver, ports, &p, true).is_err());
        }
        for port in [None, Some("USB001"), Some("USB01"), Some("LPT1:")] {
            p.usb_port = port.map(str::to_string);
            assert!(check_queue_move(&q, driver, "USB001", &p, true).is_err());
        }
    }
}
