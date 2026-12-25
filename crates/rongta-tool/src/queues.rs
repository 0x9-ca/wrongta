//! The Rongta print queues of this PC, found by name or port.

use rongta_driver::queues::QueueInfo;

use crate::error::Outcome;

/// Every local queue with a Rongta driver, as Windows lists it now.
#[cfg(windows)]
pub(crate) fn rongta_queues() -> Result<Vec<QueueInfo>, String> {
    rongta_driver::install::list_queue_infos()
}

#[cfg(not(windows))]
pub(crate) fn rongta_queues() -> Result<Vec<QueueInfo>, String> {
    Err("print queues exist only on Windows".into())
}

/// The Rongta queue called `name`. Windows ignores letter case in queue
/// names, so another spelling is accepted when it fits only one queue. Use
/// the name in the result for every further call, because some Windows
/// functions compare it exactly.
pub(crate) fn find_queue<'a>(queues: &'a [QueueInfo], name: &str) -> Outcome<&'a QueueInfo> {
    let ours = || queues.iter().filter(|q| q.rongta);
    if let Some(queue) = ours().find(|q| q.name == name) {
        return Ok(queue);
    }
    let wanted = name.to_lowercase();
    let similar: Vec<&QueueInfo> = ours().filter(|q| q.name.to_lowercase() == wanted).collect();
    if let [queue] = similar[..] {
        return Ok(queue);
    }
    if name.starts_with(r"\\") {
        return Err(format!(
            "{name:?} is a printer shared by another PC. Run wrongta-tool on that PC. Your own \
             settings for it are in its printing preferences in Windows."
        )
        .into());
    }
    let known: Vec<String> = ours().map(|q| format!("{:?}", q.name)).collect();
    Err(format!(
        "there is no Rongta print queue {name:?} on this PC{}",
        if known.is_empty() {
            String::new()
        } else {
            format!(". The Rongta queues are: {}", known.join(", "))
        }
    )
    .into())
}

/// The only Rongta queue on the Windows port `port` (USB001). For scripts:
/// PowerShell 5.1 can garble a queue name with other than ASCII letters, but
/// never a port name.
pub(crate) fn find_queue_on<'a>(queues: &'a [QueueInfo], port: &str) -> Outcome<&'a QueueInfo> {
    let found: Vec<&QueueInfo> = queues
        .iter()
        .filter(|q| q.rongta && q.uses_port(port))
        .collect();
    match found[..] {
        [queue] => Ok(queue),
        [] => Err(format!("no Rongta print queue is on port {port}").into()),
        _ => {
            let names: Vec<String> = found.iter().map(|q| format!("{:?}", q.name)).collect();
            Err(format!(
                "{} Rongta queues are on port {port}. Choose one by name: {}",
                found.len(),
                names.join(", ")
            )
            .into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(name: &str, rongta: bool) -> QueueInfo {
        QueueInfo {
            name: name.into(),
            ports: "USB001".into(),
            rongta,
        }
    }

    #[test]
    fn a_queue_is_found_as_windows_would_find_it() {
        let queues = [
            queue("Till", true),
            queue("TILL", true),
            queue("K\u{dc}CHE", true),
            queue("Office", false),
        ];
        let find = |name: &str| find_queue(&queues, name).map(|q| q.name.as_str());
        assert_eq!(find("Till"), Ok("Till"));
        assert_eq!(find("TILL"), Ok("TILL"));
        assert_eq!(find("k\u{fc}che"), Ok("K\u{dc}CHE"));
        // Two queues fit, so none is taken.
        assert!(find("till").is_err());
        for name in ["Office", "office", "Kitchen", ""] {
            let message = find(name).unwrap_err().message;
            assert!(message.contains("no Rongta print queue"), "{message}");
            assert!(message.contains("\"K\u{dc}CHE\""), "{message}");
        }
        let shared = find(r"\\till-2\Receipts").unwrap_err().message;
        assert!(shared.contains("shared by another PC"), "{shared}");
    }

    #[test]
    fn a_port_stands_for_its_only_queue() {
        let on = |name: &str, ports: &str, rongta| QueueInfo {
            name: name.into(),
            ports: ports.into(),
            rongta,
        };
        let queues = [
            on("Till", "USB001", true),
            on("Vendor", "USB001", false),
            on("A", "USB002,USB003", true),
            on("B", "USB003", true),
        ];
        assert_eq!(find_queue_on(&queues, "usb001").unwrap().name, "Till");
        assert_eq!(find_queue_on(&queues, "USB002").unwrap().name, "A");
        let several = find_queue_on(&queues, "USB003").unwrap_err().message;
        assert!(several.contains("\"A\", \"B\""), "{several}");
        assert!(find_queue_on(&queues, "USB004").is_err());
    }
}
