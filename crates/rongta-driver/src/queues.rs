//! Deciding what to do with existing print queues when a printer is
//! installed (platform-independent, so it is tested on the host).
//!
//! Earlier versions used port names based on USB instance IDs or serial
//! numbers. The installer moves those queues to the ports assigned by
//! Windows' USB port monitor so each printer keeps its existing queue.

use rongta_usb::UsbPrinter;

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

/// What to do for a printer being installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuePlan {
    /// A Rongta queue already prints to the printer's port: keep it.
    Keep { queue: String },
    /// A Rongta queue prints to the port an earlier version gave this
    /// printer: switch it to `ports` (the old port replaced by the new one).
    Migrate {
        queue: String,
        old_port: String,
        ports: String,
    },
    /// Leave the queue on its old port until the spooler can use the
    /// Windows USB port on a later installation.
    MigrateLater { queue: String, old_port: String },
    /// No queue serves this printer yet.
    Create,
}

impl QueuePlan {
    /// Postpone migration if the spooler cannot use the Windows USB port.
    pub fn migrate_when(self, new_port_usable: bool) -> QueuePlan {
        match self {
            QueuePlan::Migrate {
                queue, old_port, ..
            } if !new_port_usable => QueuePlan::MigrateLater { queue, old_port },
            plan => plan,
        }
    }
}

/// Decide how to give `printer` a queue on `usb_port`, the port Windows'
/// own USB port monitor gave it (`USB001`). A Rongta queue on that port is
/// kept. A Rongta queue on the port a version with its own port monitor
/// used (`printer.port_name`, or an older legacy name) is moved to
/// `usb_port`.
pub fn plan_usb_queue(queues: &[QueueInfo], printer: &UsbPrinter, usb_port: &str) -> QueuePlan {
    if let Some(queue) = queues.iter().find(|q| q.rongta && q.uses_port(usb_port)) {
        return QueuePlan::Keep {
            queue: queue.name.clone(),
        };
    }
    let monitor_port = |p: &str| {
        p.eq_ignore_ascii_case(&printer.port_name) || printer.is_legacy_port_name(p)
    };
    let old = queues.iter().filter(|q| q.rongta).find_map(|q| {
        q.port_list()
            .find(|p| monitor_port(p))
            .map(|old| (q, old.to_string()))
    });
    let Some((queue, old_port)) = old else {
        return QueuePlan::Create;
    };
    let ports = replace_port(&queue.ports, &old_port, usb_port);
    QueuePlan::Migrate {
        queue: queue.name.clone(),
        old_port,
        ports,
    }
}

#[cfg(test)]
mod usb_queue_tests {
    use super::*;
    use rongta_usb::Ieee1284Id;

    fn printer() -> UsbPrinter {
        let id = Ieee1284Id::parse("MFG:Rongta;SN:GD100000000000001;");
        UsbPrinter::new(
            r"\\?\usb#vid_0fe6&pid_811e#gd100000000000001#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
                .to_string(),
            "gd100000000000001".to_string(),
            0x0fe6,
            0x811e,
            Some(&id),
        )
    }

    fn queue(name: &str, ports: &str, rongta: bool) -> QueueInfo {
        QueueInfo {
            name: name.into(),
            ports: ports.into(),
            rongta,
        }
    }

    #[test]
    fn a_queue_on_the_usb_port_is_kept() {
        let p = printer();
        let queues = [queue("Receipt", "USB001", true)];
        assert_eq!(
            plan_usb_queue(&queues, &p, "USB001"),
            QueuePlan::Keep {
                queue: "Receipt".into()
            }
        );
    }

    #[test]
    fn a_monitor_port_queue_moves_to_the_usb_port() {
        let p = printer();
        let queues = [queue("Receipt", &p.port_name, true)];
        assert_eq!(
            plan_usb_queue(&queues, &p, "USB001"),
            QueuePlan::Migrate {
                queue: "Receipt".into(),
                old_port: p.port_name.clone(),
                ports: "USB001".into(),
            }
        );
    }

    #[test]
    fn foreign_queues_are_left_alone() {
        let p = printer();
        let queues = [
            queue("Vendor", "USB001", false),
            queue("Other", "USB003", true),
        ];
        assert_eq!(plan_usb_queue(&queues, &p, "USB001"), QueuePlan::Create);
    }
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

/// `ports` with every entry equal (case-insensitively) to `old` replaced by
/// `new`, without creating a duplicate entry.
pub fn replace_port(ports: &str, old: &str, new: &str) -> String {
    let mut result: Vec<&str> = Vec::new();
    for p in ports.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let p = if p.eq_ignore_ascii_case(old) { new } else { p };
        if !result.iter().any(|r| r.eq_ignore_ascii_case(p)) {
            result.push(p);
        }
    }
    result.join(",")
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
    fn upgraded_queue_is_moved_not_duplicated() {
        for p in [
            printer(None, "5&2a5d1e1&0&2"),
            printer(Some("ABC123"), "5&2a5d1e1&0&2"),
        ] {
            let queues = vec![
                queue("Rongta RP80", "RongtaUSB PORT:ID-5_2a5d1e1_0_2", true),
                queue("Office", "LPT1:", false),
            ];
            assert_eq!(
                plan_usb_queue(&queues, &p, "USB001"),
                QueuePlan::Migrate {
                    queue: "Rongta RP80".into(),
                    old_port: "RongtaUSB PORT:ID-5_2a5d1e1_0_2".into(),
                    ports: "USB001".into(),
                }
            );
        }
    }

    #[test]
    fn current_queue_is_kept_and_others_are_left_alone() {
        let p = printer(Some("ABC123"), "5&2a5d1e1&0&2");
        let queues = vec![
            queue("Old", "RongtaUSB PORT:ID-5_2a5d1e1_0_2", true),
            queue("Current", "usb001", true),
        ];
        assert_eq!(
            plan_usb_queue(&queues, &p, "USB001"),
            QueuePlan::Keep {
                queue: "Current".into()
            }
        );
        // Another socket's legacy port, or a non-Rongta queue on the legacy
        // port, is not this printer's queue.
        let queues = vec![
            queue("Other", "RongtaUSB PORT:ID-5_2a5d1e1_0_3", true),
            queue("Foreign", "RongtaUSB PORT:ID-5_2a5d1e1_0_2", false),
        ];
        assert_eq!(plan_usb_queue(&queues, &p, "USB001"), QueuePlan::Create);
    }

    #[test]
    fn only_the_rongta_queue_moves_from_a_shared_port() {
        let p = printer(None, "5&1&0&1");
        let queues = vec![
            queue("A", "RongtaUSB PORT:ID-5_1_0_1", true),
            queue("B", "RongtaUSB PORT:ID-5_1_0_1", false),
        ];
        assert_eq!(
            plan_usb_queue(&queues, &p, "USB001"),
            QueuePlan::Migrate {
                queue: "A".into(),
                old_port: "RongtaUSB PORT:ID-5_1_0_1".into(),
                ports: "USB001".into(),
            }
        );
    }

    #[test]
    fn migration_waits_for_a_usable_port() {
        let p = printer(Some("ABC123"), "5&2a5d1e1&0&2");
        let queues = vec![queue(
            "Rongta RP80",
            "RongtaUSB PORT:ID-5_2a5d1e1_0_2",
            true,
        )];
        let plan = plan_usb_queue(&queues, &p, "USB001");
        assert!(matches!(plan, QueuePlan::Migrate { .. }));
        assert_eq!(plan.clone().migrate_when(true), plan);
        assert_eq!(
            plan.migrate_when(false),
            QueuePlan::MigrateLater {
                queue: "Rongta RP80".into(),
                old_port: "RongtaUSB PORT:ID-5_2a5d1e1_0_2".into(),
            }
        );
        // Other plans are not affected.
        assert_eq!(QueuePlan::Create.migrate_when(false), QueuePlan::Create);
        let keep = QueuePlan::Keep { queue: "Q".into() };
        assert_eq!(keep.clone().migrate_when(false), keep);
    }

    #[test]
    fn ports_are_replaced_in_pooled_lists() {
        assert_eq!(replace_port("A,B, C", "b", "N"), "A,N,C");
        assert_eq!(replace_port("A,N", "A", "N"), "N");
        assert_eq!(replace_port("", "A", "N"), "");
    }
}
