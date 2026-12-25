//! Determine which printer port the property page can edit.

use rongta_monreg::{is_valid_port_name, is_valid_usb_port};

/// Which port the property page edits for a queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortTarget {
    /// Exactly one RongtaUSB port: settings can be edited.
    Single(String),
    /// The queue prints to several ports (printer pooling). Settings are per
    /// port, so the page does not guess which one to change. Holds the
    /// ports of the pool that have a `RongtaUSB PORT:` name (may be empty).
    /// Windows' own USB ports are left out: naming the printer on each takes
    /// a USB enumeration, and the page has no use for the names.
    Pooled(Vec<String>),
    /// The queue's port is not a `RongtaUSB PORT:` name (`USB001`, `LPT1:`,
    /// a TCP/IP port, ...).
    NotRongta(String),
    /// The queue is a connection to a printer shared by another computer:
    /// the settings profiles of this computer belong to its own printers.
    Remote,
    /// The port could not be determined.
    Unknown,
}

impl PortTarget {
    /// The port whose settings may be read and written, if any.
    pub fn editable_port(&self) -> Option<&str> {
        match self {
            PortTarget::Single(port) => Some(port),
            _ => None,
        }
    }

    /// One-line description shown at the top of the page.
    pub fn describe(&self, printer: &str) -> String {
        match self {
            PortTarget::Single(port) => format!(
                "{printer} - port {port}. Changes are saved in your own Wrongta settings, the same ones the Wrongta app uses."
            ),
            PortTarget::Pooled(_) => format!(
                "{printer} prints to several ports. Edit the settings of each port with the full tool."
            ),
            PortTarget::NotRongta(port) => {
                // Another kind of port never gets a printer this page knows.
                let hint = if is_valid_usb_port(port) {
                    " Switch the printer on and open this page again to see its settings."
                } else {
                    ""
                };
                format!(
                    "{printer} uses port {port}, and no connected Rongta printer was found on it.{hint}"
                )
            }
            PortTarget::Remote => format!(
                "{printer} is shared by another computer. Change its settings on that computer."
            ),
            PortTarget::Unknown => format!("{printer}: the printer port could not be determined."),
        }
    }
}

/// True for a printer connection (`\\server\queue`) as opposed to a local
/// queue.
pub fn is_remote_printer(printer_name: &str) -> bool {
    printer_name.starts_with(r"\\")
}

/// Decide which port the page edits, from the printer name and the
/// spooler's `PRINTER_INFO_2.pPortName` (a comma separated list for pooled
/// printers).
pub fn classify_port(printer_name: &str, port_list: &str) -> PortTarget {
    classify_port_with(printer_name, port_list, |_| None)
}

/// [`classify_port`] for queues on Windows' own USB ports: a `USBxxx`
/// port counts as a Rongta port when `resolve_usb` names the connected
/// printer on it (its RongtaUSB port name, found by USB enumeration). The
/// page then edits that printer's settings in the user's profile.
pub fn classify_port_with(
    printer_name: &str,
    port_list: &str,
    resolve_usb: impl Fn(&str) -> Option<String>,
) -> PortTarget {
    if is_remote_printer(printer_name) {
        return PortTarget::Remote;
    }
    let ports: Vec<&str> = port_list
        .split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    let own_name = |port: &str| is_valid_port_name(port).then(|| port.to_string());
    match ports.as_slice() {
        [] => PortTarget::Unknown,
        [port] => {
            let on_usb_port = || {
                is_valid_usb_port(port)
                    .then(|| resolve_usb(port))?
                    .filter(|key| is_valid_port_name(key))
            };
            match own_name(port).or_else(on_usb_port) {
                Some(key) => PortTarget::Single(key),
                None => PortTarget::NotRongta((*port).to_string()),
            }
        }
        many => PortTarget::Pooled(many.iter().filter_map(|p| own_name(p)).collect()),
    }
}

#[cfg(test)]
mod usb_port_tests {
    use super::*;

    const KEY: &str = "RongtaUSB PORT:SN-GD100000000000001";

    fn resolve(port: &str) -> Option<String> {
        (port == "USB001").then(|| KEY.to_string())
    }

    #[test]
    fn usb_ports_map_to_their_printer_record() {
        assert_eq!(
            classify_port_with("Receipt", "USB001", resolve),
            PortTarget::Single(KEY.to_string())
        );
        assert_eq!(
            classify_port_with("Receipt", "USB003", resolve),
            PortTarget::NotRongta("USB003".to_string())
        );
        assert_eq!(
            classify_port_with("Receipt", "LPT1:", resolve),
            PortTarget::NotRongta("LPT1:".to_string())
        );
        assert_eq!(
            classify_port_with(r"\\server\Receipt", "USB001", resolve),
            PortTarget::Remote
        );
    }

    #[test]
    fn a_pool_is_classified_without_looking_up_its_usb_ports() {
        // Each lookup lists all USB printers and can take seconds.
        let never = |port: &str| -> Option<String> { panic!("{port} was looked up") };
        assert_eq!(
            classify_port_with("Receipt", "USB001,USB003", never),
            PortTarget::Pooled(Vec::new())
        );
        assert_eq!(
            classify_port_with("Receipt", &format!("USB001,{KEY}"), never),
            PortTarget::Pooled(vec![KEY.to_string()])
        );
    }

    #[test]
    fn only_a_usb_port_can_get_a_printer_by_switching_it_on() {
        let describe = |port: &str| PortTarget::NotRongta(port.into()).describe("Receipt");
        assert!(describe("USB001").contains("Switch the printer on"));
        for port in ["LPT1:", "192.168.1.5", "FILE:"] {
            assert!(!describe(port).contains("Switch"), "{port}");
        }
    }

    #[test]
    fn a_bad_record_name_is_never_edited() {
        let bad = |_: &str| Some(r"..\Monitors".to_string());
        assert_eq!(
            classify_port_with("Receipt", "USB001", bad),
            PortTarget::NotRongta("USB001".to_string())
        );
    }

    #[test]
    fn without_a_resolver_usb_ports_stay_read_only() {
        assert_eq!(
            classify_port("Receipt", "USB001"),
            PortTarget::NotRongta("USB001".to_string())
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORT: &str = "RongtaUSB PORT:SN-12345678";

    #[test]
    fn single_rongta_port_is_editable() {
        let target = classify_port("Receipt", PORT);
        assert_eq!(target, PortTarget::Single(PORT.into()));
        assert_eq!(target.editable_port(), Some(PORT));
        // Whitespace and a trailing comma from the spooler are tolerated.
        assert_eq!(
            classify_port("Receipt", &format!(" {PORT},")),
            PortTarget::Single(PORT.into())
        );
    }

    #[test]
    fn pooled_ports_are_not_edited() {
        let other = "RongtaUSB PORT:SN-87654321";
        let target = classify_port("Receipt", &format!("{PORT},{other}"));
        assert_eq!(target, PortTarget::Pooled(vec![PORT.into(), other.into()]));
        assert_eq!(target.editable_port(), None);
        let mixed = classify_port("Receipt", &format!("LPT1:,{PORT}"));
        assert_eq!(mixed, PortTarget::Pooled(vec![PORT.into()]));
        assert_eq!(mixed.editable_port(), None);
    }

    #[test]
    fn foreign_and_malformed_ports_are_read_only() {
        for port in [
            "USB001",
            "LPT1:",
            "FILE:",
            "IP_192.168.1.5",
            "rongtausb port:SN-1",
            r"RongtaUSB PORT:SN-1\Settings",
            r"RongtaUSB PORT:..\..\x",
        ] {
            let target = classify_port("Receipt", port);
            assert_eq!(target, PortTarget::NotRongta(port.into()), "{port}");
            assert_eq!(target.editable_port(), None);
        }
        assert_eq!(classify_port("Receipt", ""), PortTarget::Unknown);
        assert_eq!(classify_port("Receipt", " , "), PortTarget::Unknown);
    }

    #[test]
    fn printer_connections_are_read_only() {
        assert_eq!(classify_port(r"\\server\Receipt", PORT), PortTarget::Remote);
        assert!(is_remote_printer(r"\\server\q"));
        assert!(!is_remote_printer("Receipt"));
    }

    #[test]
    fn descriptions_mention_the_printer() {
        for target in [
            PortTarget::Single(PORT.into()),
            PortTarget::Pooled(vec![]),
            PortTarget::NotRongta("LPT1:".into()),
            PortTarget::Remote,
            PortTarget::Unknown,
        ] {
            assert!(target.describe("Receipt").starts_with("Receipt"));
        }
    }
}
