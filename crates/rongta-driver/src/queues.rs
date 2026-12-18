//! Deciding what to do with existing print queues when a printer is
//! installed (platform-independent, so it is tested on the host).
//!
//! The tagged v0.2.0 release and earlier (current builds still report
//! version 0.2.0) named every port after the printer's USB instance with
//! `&` written as `_` (`RongtaUSB PORT:ID-5_2a5d1e1_0_2`). The same
//! printer now has a different port name (`ID-5&2a5d1e1&0&2`, or `SN-<serial>`
//! now that serial numbers are read), so a queue created by such a version
//! must be moved to the new port instead of getting a second queue next to
//! it.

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
        /// No other queue uses the old port, so it can be removed.
        old_port_unused: bool,
    },
    /// Like `Migrate`, but the spooler cannot use the new port yet (the
    /// port monitor that names it is not loaded, e.g. an updated monitor
    /// waits for a spooler restart): leave the queue on its old port, which
    /// the new monitor still resolves, and migrate on a later run.
    MigrateLater { queue: String, old_port: String },
    /// No queue serves this printer yet.
    Create,
}

impl QueuePlan {
    /// This plan, with a migration postponed unless the spooler can use the
    /// printer's new port now (`new_port_usable`). Switching a queue to a
    /// port the running monitor does not know either fails or leaves the
    /// queue on a port nothing resolves until the spooler restarts.
    pub fn migrate_when(self, new_port_usable: bool) -> QueuePlan {
        match self {
            QueuePlan::Migrate {
                queue, old_port, ..
            } if !new_port_usable => QueuePlan::MigrateLater { queue, old_port },
            plan => plan,
        }
    }
}

/// Decide how to give `printer` a queue, given the existing `queues`.
pub fn plan_queue(queues: &[QueueInfo], printer: &UsbPrinter) -> QueuePlan {
    let port = printer.port_name.as_str();
    if let Some(queue) = queues.iter().find(|q| q.rongta && q.uses_port(port)) {
        return QueuePlan::Keep {
            queue: queue.name.clone(),
        };
    }
    let legacy = queues.iter().filter(|q| q.rongta).find_map(|q| {
        q.port_list()
            .find(|p| printer.is_legacy_port_name(p))
            .map(|old| (q, old.to_string()))
    });
    let Some((queue, old_port)) = legacy else {
        return QueuePlan::Create;
    };
    let ports = replace_port(&queue.ports, &old_port, port);
    let old_port_unused = !queues
        .iter()
        .any(|q| q.name != queue.name && q.uses_port(&old_port));
    QueuePlan::Migrate {
        queue: queue.name.clone(),
        old_port,
        ports,
        old_port_unused,
    }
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
                plan_queue(&queues, &p),
                QueuePlan::Migrate {
                    queue: "Rongta RP80".into(),
                    old_port: "RongtaUSB PORT:ID-5_2a5d1e1_0_2".into(),
                    ports: p.port_name.clone(),
                    old_port_unused: true,
                }
            );
        }
    }

    #[test]
    fn current_queue_is_kept_and_others_are_left_alone() {
        let p = printer(Some("ABC123"), "5&2a5d1e1&0&2");
        let queues = vec![
            queue("Old", "RongtaUSB PORT:ID-5_2a5d1e1_0_2", true),
            queue("Current", "rongtausb port:sn-abc123", true),
        ];
        assert_eq!(
            plan_queue(&queues, &p),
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
        assert_eq!(plan_queue(&queues, &p), QueuePlan::Create);
    }

    #[test]
    fn shared_old_port_is_kept() {
        let p = printer(None, "5&1&0&1");
        let queues = vec![
            queue("A", "RongtaUSB PORT:ID-5_1_0_1", true),
            queue("B", "RongtaUSB PORT:ID-5_1_0_1", false),
        ];
        let QueuePlan::Migrate {
            old_port_unused, ..
        } = plan_queue(&queues, &p)
        else {
            panic!("expected a migration");
        };
        assert!(!old_port_unused);
    }

    #[test]
    fn migration_waits_for_a_usable_port() {
        let p = printer(Some("ABC123"), "5&2a5d1e1&0&2");
        let queues = vec![queue(
            "Rongta RP80",
            "RongtaUSB PORT:ID-5_2a5d1e1_0_2",
            true,
        )];
        let plan = plan_queue(&queues, &p);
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
