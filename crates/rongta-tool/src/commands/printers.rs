//! `list`, `ports`, `info` and `id`.

use rongta_driver::queues::{queues_of_printer, QueueInfo};
use rongta_usb::{NotAllowedPrinter, UsbPrinter};

use crate::error::Outcome;
use crate::json::{object, Json};
use crate::output::{self, out, warning};
use crate::select::{case_collision, id_option};
use crate::target::Target;

pub(crate) fn list(target: &Target) -> Outcome {
    let printers = target.printers()?;
    // The Windows queues as Windows has them now, matched to each printer by
    // its USB port (a renamed queue shows its new name).
    let queues = target.queues().unwrap_or_else(|e| {
        warning!("cannot read the Windows print queues: {e}");
        Vec::new()
    });
    printers_document(target, &printers, Some(&queues));
    if printers.is_empty() {
        out!("no USB printer found");
    }
    for (i, p) in printers.iter().enumerate() {
        out!("{}", list_line(p, &queues));
        if let Some(other) = case_collision(&printers, i) {
            out!(
                "  warning: This port name and {} are the same or differ only in letter case. \
                 The install command skips both printers. Use --id to choose one.",
                other.port_name
            );
        }
    }
    Ok(())
}

/// List the printers by port name with their Windows queues.
pub(crate) fn ports(target: &Target) -> Outcome {
    let printers = target.printers()?;
    // Without the queue list the printers are still listed, then the error
    // says the queue column is incomplete.
    let queues = target.queues();
    printers_document(target, &printers, queues.as_deref().ok());
    for line in ports_lines(&printers, queues.as_deref().unwrap_or_default()) {
        out!("{line}");
    }
    queues.map_err(|e| format!("cannot list the print queues: {e}"))?;
    Ok(())
}

pub(crate) fn info(target: &Target) -> Outcome {
    let p = target.printer()?;
    output::document(object! { "printer" => printer_json(&p, None) });
    for line in info_lines(&p) {
        out!("{line}");
    }
    Ok(())
}

pub(crate) fn id(target: &Target) -> Outcome {
    let p = target.printer()?;
    output::document(object! { "printer" => printer_json(&p, None) });
    out!(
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

/// The JSON document of `list` and `ports`, and the warnings about printers
/// that cannot be used yet. `queues` is `None` when they could not be read.
fn printers_document(target: &Target, printers: &[UsbPrinter], queues: Option<&[QueueInfo]>) {
    let not_allowed = target.not_allowed();
    for printer in &not_allowed {
        warning!("{}", printer.hint());
    }
    let list: Vec<Json> = printers.iter().map(|p| printer_json(p, queues)).collect();
    let blocked: Vec<Json> = not_allowed.iter().map(not_allowed_json).collect();
    output::document(object! { "printers" => list, "not_allowed" => blocked });
}

pub(crate) fn not_allowed_json(p: &NotAllowedPrinter) -> Json {
    object! {
        "usb_id" => p.usb_id(),
        "name" => p.name.as_ref(),
        "usb_instance" => &p.instance,
        "usb_port" => p.usb_port.as_ref(),
    }
}

/// Everything known about a printer. The queues are left out when `None`.
pub(crate) fn printer_json(p: &UsbPrinter, queues: Option<&[QueueInfo]>) -> Json {
    let mut printer = object! {
        "port" => &p.port_name,
        "id" => p.id.to_string(),
        "usb_id" => format!("{:04X}:{:04X}", p.vid, p.pid),
        "manufacturer" => p.manufacturer.as_ref(),
        "model" => p.model.as_ref(),
        "serial" => p.serial.as_ref(),
        "serial_shared" => p.serial_conflict,
        "answered_id_request" => !p.id_query_failed,
        "usb_port" => p.usb_port.as_ref(),
        "usb_instance" => &p.instance,
        "device_path" => &p.path,
    };
    if let (Json::Object(fields), Some(queues)) = (&mut printer, queues) {
        fields.push(("queues", queue_names(p, queues).into()));
    }
    printer
}

/// The Rongta queues of a printer, found by its USB port, never by name.
fn queue_names<'a>(p: &UsbPrinter, queues: &'a [QueueInfo]) -> Vec<&'a str> {
    queues_of_printer(queues, p)
        .into_iter()
        .map(|q| q.name.as_str())
        .collect()
}

fn queue_text(p: &UsbPrinter, queues: &[QueueInfo]) -> String {
    let names = queue_names(p, queues);
    if names.is_empty() {
        // It can have a queue with another driver.
        "(no Rongta queue)".to_string()
    } else {
        names.join(", ")
    }
}

/// The lines of `ports`: one per printer, its port name (as `--port` takes
/// it), the USB port Windows gave it and the Rongta queues printing to
/// that USB port. This list groups port names without regard to case, while
/// `--port` requires an exact match.
fn ports_lines(printers: &[UsbPrinter], queues: &[QueueInfo]) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut lines = Vec::new();
    for p in printers {
        if !seen.insert(p.port_name.to_ascii_lowercase()) {
            continue;
        }
        lines.push(format!(
            "{}  {}  {}",
            p.port_name,
            p.usb_port.as_deref().unwrap_or("(no USB port yet)"),
            queue_text(p, queues)
        ));
    }
    if lines.is_empty() {
        lines.push("no printers connected".to_string());
    }
    lines
}

/// One line of `list`: the printer's Rongta queues, its USB port, serial
/// number, USB IDs and the `--id` that selects it.
fn list_line(p: &UsbPrinter, queues: &[QueueInfo]) -> String {
    let mut line = format!(
        "{:<32} {:<8} serial {:<20} {:04X}:{:04X}  {}",
        queue_text(p, queues),
        p.usb_port.as_deref().unwrap_or("-"),
        p.serial.as_deref().unwrap_or("-"),
        p.vid,
        p.pid,
        id_option(&p.id),
    );
    if p.serial_conflict {
        line.push_str("  [serial shared with another printer]");
    }
    if p.id_query_failed {
        line.push_str("  [did not say its name and serial number]");
    }
    line
}

fn info_lines(p: &UsbPrinter) -> Vec<String> {
    let text = |value: &Option<String>| value.clone().unwrap_or_else(|| "?".into());
    let mut lines = vec![
        format!("port:          {}", p.port_name),
        format!("identity:      {}", p.id),
        format!("vid/pid:       {:04X}:{:04X}", p.vid, p.pid),
        format!("manufacturer:  {}", text(&p.manufacturer)),
        format!("model:         {}", text(&p.model)),
        format!("serial:        {}", text(&p.serial)),
    ];
    if p.serial_conflict {
        lines.push(
            "               (shared with another printer; addressed by USB instance)".into(),
        );
    }
    if p.id_query_failed {
        lines.push(
            "               (the printer did not answer when it was asked for its name and serial \
             number; switch it off and on, then try again)"
                .into(),
        );
    }
    lines.push(format!("usb instance:  {}", p.instance));
    lines.push(format!("device path:   {}", p.path));
    lines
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
        assert!(none.starts_with("(no Rongta queue) "), "{none}");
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
        assert_eq!(lines[2], format!("{}  (no USB port yet)  (no Rongta queue)", c.port_name));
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
