//! `list`, `ports`, `info` and `id`.

use rongta_usb::UsbPrinter;

use crate::cli::Cli;
use crate::select::case_collision;
use crate::target::{enumerate_printers, select};

pub(crate) fn list() -> Result<(), String> {
    let printers = enumerate_printers()?;
    if printers.is_empty() {
        println!("no USB printer found");
    }
    // The Windows queues as Windows has them now, matched to each printer by
    // its USB port (a renamed queue shows its new name).
    let queues = list_queue_infos().unwrap_or_else(|e| {
        eprintln!("warning: cannot read the Windows print queues: {e}");
        Vec::new()
    });
    for (i, p) in printers.iter().enumerate() {
        println!("{}", list_line(p, &queues));
        if let Some(other) = case_collision(&printers, i) {
            println!(
                "  warning: This port name differs from {} only in letter case. \
                 Use the exact case with --port. The install command skips both printers.",
                other.port_name
            );
        }
    }
    Ok(())
}

pub(crate) fn info(cli: &Cli) -> Result<(), String> {
    print_info(&select(cli)?);
    Ok(())
}

pub(crate) fn id(cli: &Cli) -> Result<(), String> {
    let p = select(cli)?;
    println!(
        "manufacturer: {}\nmodel: {}\nserial: {}\nvid/pid: {:04X}:{:04X}\npath: {}\nport: {}",
        p.manufacturer.as_deref().unwrap_or("?"),
        p.model.as_deref().unwrap_or("?"),
        p.serial.as_deref().unwrap_or("?"),
        p.vid,
        p.pid,
        p.path,
        p.port_name
    );
    Ok(())
}

/// List connected printers and their Windows queues using USB enumeration
/// and the spooler's queue list.
pub(crate) fn ports_command() -> Result<(), String> {
    let printers = enumerate_printers()?;
    // Without the queue list the printers are still listed, then the error
    // says the queue column is incomplete.
    let (queues, queue_error) = match list_queue_infos() {
        Ok(queues) => (queues, None),
        Err(e) => (Vec::new(), Some(format!("cannot list the print queues: {e}"))),
    };
    for line in ports_lines(&printers, &queues) {
        println!("{line}");
    }
    queue_error.map_or(Ok(()), Err)
}

/// The lines of `ports`: one per printer, its port name (as `--port` takes
/// it), the USB port Windows gave it and the Windows queues printing to
/// that USB port (found by port, never by name). This list groups port
/// names without regard to case, while `--port` requires an exact match.
pub(crate) fn ports_lines(
    printers: &[rongta_usb::UsbPrinter],
    queues: &[rongta_driver::queues::QueueInfo],
) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    for p in printers {
        if !seen.insert(p.port_name.to_ascii_lowercase()) {
            continue;
        }
        let names: Vec<&str> = rongta_driver::queues::queues_of_printer(queues, p)
            .into_iter()
            .map(|q| q.name.as_str())
            .collect();
        lines.push(format!(
            "{}  {}  {}",
            p.port_name,
            p.usb_port.as_deref().unwrap_or("(no USB port yet)"),
            if names.is_empty() {
                "(no Windows queue)".to_string()
            } else {
                names.join(", ")
            }
        ));
    }
    if lines.is_empty() {
        lines.push("no printers connected".to_string());
    }
    lines
}

#[cfg(windows)]
pub(crate) fn list_queue_infos() -> Result<Vec<rongta_driver::queues::QueueInfo>, String> {
    rongta_driver::install::list_queue_infos()
}

#[cfg(not(windows))]
pub(crate) fn list_queue_infos() -> Result<Vec<rongta_driver::queues::QueueInfo>, String> {
    Ok(Vec::new())
}

/// One line of `list`: the printer's Windows queues (found by its USB port,
/// never by name), its USB port, serial number, USB IDs and the `--id` that
/// selects it.
pub(crate) fn list_line(p: &rongta_usb::UsbPrinter, queues: &[rongta_driver::queues::QueueInfo]) -> String {
    let names: Vec<&str> = rongta_driver::queues::queues_of_printer(queues, p)
        .into_iter()
        .map(|q| q.name.as_str())
        .collect();
    format!(
        "{:<32} {:<8} serial {:<20} {:04X}:{:04X}  --id {}{}",
        if names.is_empty() {
            "(no Windows queue)".to_string()
        } else {
            names.join(", ")
        },
        p.usb_port.as_deref().unwrap_or("-"),
        p.serial.as_deref().unwrap_or("-"),
        p.vid,
        p.pid,
        p.id,
        if p.serial_conflict {
            "  [serial shared with another printer]"
        } else {
            ""
        }
    )
}

pub(crate) fn print_info(p: &UsbPrinter) {
    println!("port:          {}", p.port_name);
    println!("identity:      {}", p.id);
    println!("vid/pid:       {:04X}:{:04X}", p.vid, p.pid);
    println!(
        "manufacturer:  {}",
        p.manufacturer.as_deref().unwrap_or("?")
    );
    println!("model:         {}", p.model.as_deref().unwrap_or("?"));
    println!("serial:        {}", p.serial.as_deref().unwrap_or("?"));
    if p.serial_conflict {
        println!("               (shared with another printer; addressed by USB instance)");
    }
    println!("usb instance:  {}", p.instance);
    println!("device path:   {}", p.path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_names_a_printer_by_its_renamed_windows_queue() {
        let id = rongta_usb::Ieee1284Id::parse("MFG:RONGTA;MDL:80Series2;SN:GD100000000000001;");
        let mut p = UsbPrinter::new(
            r"\\?\usb#vid_0fe6&pid_811e#gd100000000000001#{28d78fad-5a12-11d1-ae5b-0000f803a8c2}"
                .into(),
            "GD100000000000001".into(),
            0x0fe6,
            0x811e,
            Some(&id),
        );
        p.usb_port = Some("USB001".into());
        let queue = |name: &str, port: &str| rongta_driver::queues::QueueInfo {
            name: name.into(),
            ports: port.into(),
            rongta: true,
        };
        let line = list_line(&p, &[queue("ReceiptPrinter_2", "USB003"), queue("BackCounter", "USB001")]);
        assert!(line.starts_with("BackCounter "), "{line}");
        assert!(line.contains(" USB001 "), "{line}");
        assert!(line.contains("serial GD100000000000001"), "{line}");
        assert!(!line.contains("RongtaUSB PORT"), "{line}");
        let none = list_line(&p, &[queue("ReceiptPrinter_2", "USB003")]);
        assert!(none.starts_with("(no Windows queue) "), "{none}");
    }

    #[test]
    fn ports_lists_each_printer_with_its_queues_found_by_usb_port() {
        let printer = |serial: &str, usb: Option<&str>| {
            let id = rongta_usb::Ieee1284Id::parse(&format!("MFG:RONGTA;MDL:80Series2;SN:{serial};"));
            let mut p = UsbPrinter::new(
                format!(r"\\?\usb#vid_0fe6&pid_811e#{serial}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"),
                serial.into(),
                0x0fe6,
                0x811e,
                Some(&id),
            );
            p.usb_port = usb.map(str::to_string);
            p
        };
        let queue = |name: &str, port: &str, rongta: bool| rongta_driver::queues::QueueInfo {
            name: name.into(),
            ports: port.into(),
            rongta,
        };
        let a = printer("GD100000000000001", Some("USB001"));
        let b = printer("GD1000000000A0002", Some("USB003"));
        let c = printer("GD1000000000000AA", None);
        let queues = [
            queue("FrontCounter", "USB001", true),
            queue("ReceiptPrinter_2", "USB003", true),
            // A queue of another driver on the same USB port is not ours.
            queue("Vendor", "USB003", false),
        ];
        let lines = ports_lines(&[a.clone(), b.clone(), c.clone()], &queues);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert_eq!(lines[0], format!("{}  USB001  FrontCounter", a.port_name));
        assert_eq!(lines[1], format!("{}  USB003  ReceiptPrinter_2", b.port_name));
        assert_eq!(lines[2], format!("{}  (no USB port yet)  (no Windows queue)", c.port_name));
        // Every printer's port name is one the `--port` selector accepts.
        for p in [&a, &b, &c] {
            assert!(rongta_monreg::is_valid_port_name(&p.port_name), "{}", p.port_name);
        }
        // The same printer twice (case only) is listed once.
        let mut twin = a.clone();
        twin.port_name = a.port_name.to_ascii_uppercase();
        assert_eq!(ports_lines(&[a.clone(), twin], &queues).len(), 1);
        // A renamed queue is still found: by its USB port.
        let renamed = [queue("Kitchen", "USB001", true)];
        assert!(ports_lines(std::slice::from_ref(&a), &renamed)[0].ends_with("  USB001  Kitchen"));
        assert_eq!(ports_lines(&[], &queues), vec!["no printers connected".to_string()]);
    }
}
