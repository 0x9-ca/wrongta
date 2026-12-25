//! Can Windows tell the connected printers apart?
//!
//! Queues print to the ports of Windows' own USB port monitor (`USB001`,
//! ...). Windows keeps such a port with the device instance, and the
//! instance ID of a USB device is its serial number when the device reports
//! one. Printers without a serial number, or two printers with the same
//! one, get instance IDs built from the USB socket instead, so their ports
//! (and queues) follow the socket. These checks find that case before
//! install, so the user can decide what to do.
//!
//! Platform independent, so it is tested on the host.

use rongta_usb::usb_ids::is_automatic;
use rongta_usb::{usb_serial_from_instance, UsbPrinter};

/// Parent key (below `HKEY_LOCAL_MACHINE`) of Windows' per-model USB
/// flags. Microsoft documents it as
/// `HKLM\SYSTEM\CurrentControlSet\Control\usbflags\<vvvvpppprrrr>`
/// ("USB device-specific registry settings", learn.microsoft.com).
pub const USBFLAGS_KEY: &str = r"SYSTEM\CurrentControlSet\Control\usbflags";

/// REG_BINARY value under the model's `usbflags` key: 0x01 makes the USB
/// driver stack ignore the device's serial number and tie the device
/// instance to the port it is attached to (same Microsoft page).
pub const IGNORE_SERIAL_VALUE: &str = "IgnoreHWSerNum";

/// Sub key of [`USBFLAGS_KEY`] for one model: VID, PID and `bcdDevice`
/// revision as four hex digits each. `None` for a USB ID that is not
/// handled automatically, so the flag is never set for other devices.
pub fn usbflags_subkey(vid: u16, pid: u16, revision: u16) -> Option<String> {
    is_automatic(vid, pid).then(|| format!("{vid:04X}{pid:04X}{revision:04X}"))
}

/// VID, PID and revision of a [`USBFLAGS_KEY`] sub key name, for an
/// automatically handled USB ID only. The name must be exactly twelve hex
/// digits. Used to find flags with no printer connected.
pub fn parse_usbflags_subkey(name: &str) -> Option<(u16, u16, u16)> {
    if name.len() != 12 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let vid = u16::from_str_radix(&name[0..4], 16).ok()?;
    let pid = u16::from_str_radix(&name[4..8], 16).ok()?;
    let revision = u16::from_str_radix(&name[8..12], 16).ok()?;
    is_automatic(vid, pid).then_some((vid, pid, revision))
}

#[cfg(test)]
mod usbflags_name_tests {
    use super::*;

    #[test]
    fn only_automatic_twelve_digit_names_are_parsed() {
        assert_eq!(
            parse_usbflags_subkey("0FE6811E0100"),
            Some((0x0FE6, 0x811E, 0x0100))
        );
        assert_eq!(
            parse_usbflags_subkey("0fe6811e0200"),
            Some((0x0FE6, 0x811E, 0x0200))
        );
        assert_eq!(parse_usbflags_subkey("04B802020100"), None);
        assert_eq!(parse_usbflags_subkey("0FE6811E"), None);
        assert_eq!(parse_usbflags_subkey("0FE6811E01000"), None);
        assert_eq!(parse_usbflags_subkey("0FE6811E01G0"), None);
        assert_eq!(parse_usbflags_subkey("+FE6811E0100"), None);
        let round = usbflags_subkey(0x0FE6, 0x811E, 0x0100).unwrap();
        assert_eq!(
            parse_usbflags_subkey(&round),
            Some((0x0FE6, 0x811E, 0x0100))
        );
    }
}

/// Why printers of one model cannot be told apart by serial number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerialProblem {
    /// Windows built this printer's instance ID from its USB socket (no
    /// usable USB serial number, or the serial number is ignored).
    NoSerial { instance: String },
    /// Several printers report this serial number.
    SharedSerial { serial: String, count: usize },
}

/// Result of [`check_serials`] for one model (VID, PID).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialCheck {
    pub vid: u16,
    pub pid: u16,
    /// `bcdDevice` of the printers, when Windows reported it for all of
    /// them and it is the same.
    pub revision: Option<u16>,
    pub problems: Vec<SerialProblem>,
    /// Windows uses the serial number of at least one of the printers, so
    /// [`IGNORE_SERIAL_VALUE`] would change something. It does nothing for a
    /// printer that Windows ties to its USB socket already.
    pub flag_would_help: bool,
}

/// What is known about [`IGNORE_SERIAL_VALUE`] of a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SerialFlag {
    NotSet,
    /// Set by an earlier run or by hand.
    Set,
}

/// Check every automatically handled model among `printers`. Returns only
/// the models that have a problem.
pub fn check_serials(printers: &[UsbPrinter]) -> Vec<SerialCheck> {
    let mut models: Vec<(u16, u16)> = printers
        .iter()
        .filter(|p| is_automatic(p.vid, p.pid))
        .map(|p| (p.vid, p.pid))
        .collect();
    models.sort_unstable();
    models.dedup();
    models
        .into_iter()
        .filter_map(|(vid, pid)| {
            let group: Vec<&UsbPrinter> = printers
                .iter()
                .filter(|p| p.vid == vid && p.pid == pid)
                .collect();
            let mut problems = Vec::new();
            for p in &group {
                if usb_serial_from_instance(&p.instance).is_none() {
                    problems.push(SerialProblem::NoSerial {
                        instance: p.instance.clone(),
                    });
                }
            }
            let mut serials: Vec<String> = group
                .iter()
                .filter_map(|p| {
                    usb_serial_from_instance(&p.instance)
                        .map(str::to_ascii_uppercase)
                        .or_else(|| {
                            p.serial_conflict
                                .then(|| p.serial.as_deref().map(str::to_ascii_uppercase))
                                .flatten()
                        })
                })
                .collect();
            serials.sort();
            for serial in serials.iter() {
                let count = serials.iter().filter(|s| *s == serial).count();
                let shared = SerialProblem::SharedSerial {
                    serial: serial.clone(),
                    count,
                };
                if count > 1 && !problems.contains(&shared) {
                    problems.push(shared);
                }
            }
            if problems.is_empty() {
                return None;
            }
            let first = group.first().and_then(|p| p.revision);
            let revision = first.filter(|r| group.iter().all(|p| p.revision == Some(*r)));
            Some(SerialCheck {
                vid,
                pid,
                revision,
                problems,
                flag_would_help: group
                    .iter()
                    .any(|p| usb_serial_from_instance(&p.instance).is_some()),
            })
        })
        .collect()
}

/// Plain explanation of a [`SerialCheck`] for the person installing. It
/// describes [`IGNORE_SERIAL_VALUE`] only where that would help.
pub fn explain(check: &SerialCheck) -> String {
    explain_with_flag(check, SerialFlag::NotSet)
}

/// [`explain`] for a known state of the flag.
pub fn explain_with_flag(check: &SerialCheck, flag: SerialFlag) -> String {
    let mut out = format!(
        "The printers with USB ID {:04X}:{:04X} cannot all be told apart by serial number:\n",
        check.vid, check.pid
    );
    for problem in &check.problems {
        match problem {
            SerialProblem::NoSerial { instance } => out.push_str(&format!(
                "  - the printer at USB instance {instance} reports no serial number Windows uses\n"
            )),
            SerialProblem::SharedSerial { serial, count } => out.push_str(&format!(
                "  - {count} printers report the same serial number {serial}\n"
            )),
        }
    }
    out.push_str(
        "Windows then ties each of these printers, its USB port (USB001, USB002, ...) and \
         so its print queue to the USB socket it is plugged into. A printer moved to \
         another socket is reached through the queue of that socket.\n",
    );
    if flag == SerialFlag::Set {
        out.push_str(&format!(
            "Windows was told earlier to ignore the serial number of USB ID {:04X}:{:04X}, so \
             this is the rule for every printer of this model. `wrongta-tool serial-flag remove` \
             undoes it.\n",
            check.vid, check.pid
        ));
        return out;
    }
    if let Some(sub) = check
        .revision
        .filter(|_| check.flag_would_help)
        .and_then(|rev| usbflags_subkey(check.vid, check.pid, rev))
    {
        out.push_str(&format!(
            "This matters only if the printers share a serial number. Then only one of them can \
             use it, and which one can change. To tie every printer of this model to its socket, \
             Windows can be told to \
             ignore the serial number of USB ID {:04X}:{:04X} only (registry value \
             {IGNORE_SERIAL_VALUE} = 01 under HKLM\\{USBFLAGS_KEY}\\{sub}). No other device \
             is affected. A printer with a serial number of its own is then tied to its socket \
             too and may get another USB port. Afterwards unplug and replug these printers (or restart \
             Windows) and run install again. `wrongta-tool serial-flag remove` undoes it.\n",
            check.vid, check.pid
        ));
    }
    out
}

/// Identification receipt printed through a queue, so the user can see
/// which printer the queue reaches. Plain ASCII text, then a feed and a
/// partial cut (ESC/POS `GS V 66 0`).
///
/// The printer's code page is not known, so any other letter prints as `?`.
/// Two such names can look the same, but the port and USB instance differ.
pub fn identify_receipt(queue: &str, usb_port: &str, printer: &UsbPrinter) -> Vec<u8> {
    let clean = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_control())
            .map(|c| if c.is_ascii() { c } else { '?' })
            .take(64)
            .collect()
    };
    let serial = printer
        .serial
        .as_deref()
        .or_else(|| usb_serial_from_instance(&printer.instance))
        .unwrap_or("none");
    let lines = [
        "Which printer is this?".to_string(),
        format!("Queue: {}", clean(queue)),
        format!("Port: {}", clean(usb_port)),
        format!("USB instance: {}", clean(&printer.instance)),
        format!("Serial: {}", clean(serial)),
    ];
    let mut out = vec![0x1B, 0x40];
    for line in &lines {
        out.extend_from_slice(line.as_bytes());
        out.push(b'\n');
    }
    out.extend_from_slice(b"\n\n\n");
    out.extend_from_slice(&[0x1D, 0x56, 0x42, 0x00]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn printer(instance: &str, vid: u16, pid: u16) -> UsbPrinter {
        let path = format!(r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#{instance}#{{guid}}");
        let mut p = UsbPrinter::new(path, instance.to_string(), vid, pid, None);
        p.revision = Some(0x0100);
        p
    }

    #[test]
    fn the_flag_is_explained_only_where_it_helps() {
        // One printer without a serial number: already tied to its socket.
        let alone = [printer("5&2a5d1e1&0&2", 0x0FE6, 0x811E)];
        let check = &check_serials(&alone)[0];
        assert!(!check.flag_would_help);
        assert!(!explain(check).contains(IGNORE_SERIAL_VALUE));
        // One of two uses its serial number, which the other may share.
        let mixed = [
            printer("5&2a5d1e1&0&2", 0x0FE6, 0x811E),
            printer("GD100000000000001", 0x0FE6, 0x811E),
        ];
        let check = &check_serials(&mixed)[0];
        assert!(check.flag_would_help);
        let text = explain(check);
        assert!(text.contains(IGNORE_SERIAL_VALUE), "{text}");
        assert!(text.contains("only if the printers share a serial number"), "{text}");
        assert!(text.contains("may get another USB port"), "{text}");
        assert_eq!(text, explain_with_flag(check, SerialFlag::NotSet));
    }

    #[test]
    fn a_flag_that_is_set_is_not_recommended_again() {
        let printers = [
            printer("5&2a5d1e1&0&2", 0x0FE6, 0x811E),
            printer("GD100000000000001", 0x0FE6, 0x811E),
        ];
        for printers in [&printers[..1], &printers[..]] {
            let text = explain_with_flag(&check_serials(printers)[0], SerialFlag::Set);
            assert!(text.contains("was told earlier to ignore"), "{text}");
            assert!(text.contains("serial-flag remove"), "{text}");
            assert!(!text.contains("run install again"), "{text}");
        }
    }

    #[test]
    fn distinct_serials_pass() {
        let printers = [
            printer("GD100000000000001", 0x0FE6, 0x811E),
            printer("GD1000000000A0002", 0x0FE6, 0x811E),
        ];
        assert!(check_serials(&printers).is_empty());
    }

    #[test]
    fn missing_serials_are_reported() {
        let printers = [
            printer("5&2a5d1e1&0&2", 0x0FE6, 0x811E),
            printer("GD1000000000A0002", 0x0FE6, 0x811E),
        ];
        let checks = check_serials(&printers);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].revision, Some(0x0100));
        assert_eq!(
            checks[0].problems,
            vec![SerialProblem::NoSerial {
                instance: "5&2a5d1e1&0&2".into()
            }]
        );
        let text = explain(&checks[0]);
        assert!(text.contains(r"usbflags\0FE6811E0100"));
        assert!(text.is_ascii());
    }

    #[test]
    fn shared_serials_are_reported_once() {
        let mut a = printer("5&1&0&1", 0x0FE6, 0x811E);
        let mut b = printer("5&1&0&2", 0x0FE6, 0x811E);
        for p in [&mut a, &mut b] {
            p.serial = Some("abc".into());
            p.serial_conflict = true;
        }
        let checks = check_serials(&[a, b]);
        let shared: Vec<_> = checks[0]
            .problems
            .iter()
            .filter(|p| matches!(p, SerialProblem::SharedSerial { .. }))
            .collect();
        assert_eq!(
            shared,
            vec![&SerialProblem::SharedSerial {
                serial: "ABC".into(),
                count: 2
            }]
        );
    }

    #[test]
    fn other_models_are_never_checked_or_flagged() {
        let printers = [printer("5&2a5d1e1&0&2", 0x04B8, 0x0202)];
        assert!(check_serials(&printers).is_empty());
        assert_eq!(usbflags_subkey(0x04B8, 0x0202, 0x0100), None);
        assert_eq!(
            usbflags_subkey(0x0FE6, 0x811E, 0x0100).as_deref(),
            Some("0FE6811E0100")
        );
    }

    #[test]
    fn mixed_revisions_give_no_flag_key() {
        let a = printer("5&1&0&1", 0x0FE6, 0x811E);
        let mut b = printer("5&1&0&2", 0x0FE6, 0x811E);
        b.revision = Some(0x0200);
        let checks = check_serials(&[a, b]);
        assert_eq!(checks[0].revision, None);
        assert!(!explain(&checks[0]).contains("usbflags"));
    }

    #[test]
    fn identify_receipt_is_plain_ascii() {
        let p = printer("GD100000000000001", 0x0FE6, 0x811E);
        let data = identify_receipt("Rongta \u{1b}RP332", "USB001", &p);
        assert_eq!(&data[..2], &[0x1B, 0x40]);
        assert!(data.ends_with(&[0x1D, 0x56, 0x42, 0x00]));
        let text = &data[2..data.len() - 4];
        assert!(!text.contains(&0x1B));
        assert!(String::from_utf8_lossy(text).contains("Queue: Rongta RP332"));
    }

    #[test]
    fn identify_receipt_shows_that_letters_are_missing() {
        let mut p = printer("GD100000000000001", 0x0FE6, 0x811E);
        let text = |queue: &str, p: &UsbPrinter| -> String {
            let data = identify_receipt(queue, "USB001", p);
            assert!(data.is_ascii());
            String::from_utf8(data).unwrap()
        };
        assert!(text("厨房", &p).contains("Queue: ??\n"));
        assert!(text("Küche 2", &p).contains("Queue: K?che 2\n"));
        // The RP332 reports its serial number to USB only.
        assert!(text("Q", &p).contains("Serial: GD100000000000001\n"));
        p.instance = "5&2a5d1e1&0&2".into();
        assert!(text("Q", &p).contains("Serial: none\n"));
        p.serial = Some("FROM-1284".into());
        assert!(text("Q", &p).contains("Serial: FROM-1284\n"));
    }
}
