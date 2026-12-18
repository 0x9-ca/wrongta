//! Choosing the printer a command acts on.
//!
//! Selection never guesses: an explicit `--port` or `--id` must match exactly
//! one connected printer, and without a selector there must be exactly one
//! printer. Every other case is an error that lists the candidates together
//! with the `--id` value that addresses each of them.

use rongta_usb::{DeviceId, UsbPrinter};

/// How the user asked for a printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selector<'a> {
    /// No `--port` or `--id`.
    Any,
    /// `--port <name>`: exact (case-sensitive) port name.
    Port(&'a str),
    /// `--id <identity>`: `serial:<s>` / `instance:<s>`, or a port token
    /// such as `SN-ABC123` / `ID-5&2a5d1e1&0&2`.
    Id(&'a str),
}

impl<'a> Selector<'a> {
    /// Build a selector from the CLI options. Giving both is an error
    /// (clap already refuses it; this keeps the function total).
    pub fn from_options(port: Option<&'a str>, id: Option<&'a str>) -> Result<Self, String> {
        match (port, id) {
            (Some(_), Some(_)) => Err("give either --port or --id, not both".into()),
            (Some(port), None) => Ok(Selector::Port(port)),
            (None, Some(id)) => Ok(Selector::Id(id)),
            (None, None) => Ok(Selector::Any),
        }
    }

    pub fn is_explicit(self) -> bool {
        self != Selector::Any
    }
}

/// One line describing a printer and how to address it.
pub fn describe(p: &UsbPrinter) -> String {
    let mut line = format!("{}  (--id {})", p.port_name, p.id);
    if p.serial_conflict {
        line.push_str("  [serial shared with another printer]");
    }
    line
}

fn candidate_list(printers: &[&UsbPrinter]) -> String {
    printers
        .iter()
        .map(|p| format!("\n  {}", describe(p)))
        .collect()
}

/// True when `wanted` (an `--id` value) addresses `p`.
fn id_matches(p: &UsbPrinter, wanted: &str, parsed: Option<&DeviceId>) -> bool {
    match parsed {
        Some(id) => p.matches_identity(id),
        // A port token: the printer's own identity, or its instance token
        // (which always addresses exactly one device).
        None => p.id.token() == wanted || p.instance_id().token() == wanted,
    }
}

/// Index of the printer `selector` addresses in `printers`.
pub fn select_index(printers: &[UsbPrinter], selector: Selector<'_>) -> Result<usize, String> {
    let all: Vec<&UsbPrinter> = printers.iter().collect();
    let matches: Vec<usize> = match selector {
        Selector::Any => {
            return match printers.len() {
                0 => Err("no USB printer found".into()),
                1 => Ok(0),
                n => Err(format!(
                    "{n} printers connected, select one with --port or --id:{}",
                    candidate_list(&all)
                )),
            };
        }
        Selector::Port(port) => {
            let matches: Vec<usize> = (0..printers.len())
                .filter(|&i| printers[i].port_name == port)
                .collect();
            if matches.is_empty() {
                let hint = printers
                    .iter()
                    .find(|p| p.port_name.eq_ignore_ascii_case(port))
                    .map(|p| {
                        format!(
                            "\nport names are case-sensitive; did you mean {:?}?",
                            p.port_name
                        )
                    })
                    .unwrap_or_default();
                return Err(format!(
                    "no printer for port {port:?}{hint}{}",
                    connected_suffix(&all)
                ));
            }
            matches
        }
        Selector::Id(wanted) => {
            let parsed = wanted.parse::<DeviceId>().ok();
            let matches: Vec<usize> = (0..printers.len())
                .filter(|&i| id_matches(&printers[i], wanted, parsed.as_ref()))
                .collect();
            if matches.is_empty() {
                // A serial that several printers report addresses none of
                // them: say so instead of "not found".
                let sharing: Vec<&UsbPrinter> = printers
                    .iter()
                    .filter(|p| {
                        p.serial_conflict
                            && p.serial_id().is_some_and(|sid| {
                                parsed.as_ref() == Some(&sid) || sid.token() == wanted
                            })
                    })
                    .collect();
                if !sharing.is_empty() {
                    return Err(format!(
                        "{} printers report the serial of {wanted:?}; select one by its USB \
                         instance instead:{}",
                        sharing.len(),
                        candidate_list(&sharing)
                    ));
                }
                return Err(format!(
                    "no printer with identity {wanted:?}{}",
                    connected_suffix(&all)
                ));
            }
            matches
        }
    };
    match matches.as_slice() {
        [index] => Ok(*index),
        _ => {
            let ambiguous: Vec<&UsbPrinter> = matches.iter().map(|&i| &printers[i]).collect();
            Err(format!(
                "{} printers match; select one by its USB instance:{}",
                ambiguous.len(),
                candidate_list(&ambiguous)
            ))
        }
    }
}

fn connected_suffix(all: &[&UsbPrinter]) -> String {
    if all.is_empty() {
        "\nno USB printer is connected".into()
    } else {
        format!("\nconnected printers:{}", candidate_list(all))
    }
}

/// Another connected printer whose port name differs from that of
/// `printers[index]` only in letter case.
///
/// Registry keys and file names on Windows are case-insensitive, so such
/// printers would share the port monitor's per-port settings.
pub fn case_collision(printers: &[UsbPrinter], index: usize) -> Option<&UsbPrinter> {
    let name = &printers.get(index)?.port_name;
    printers
        .iter()
        .enumerate()
        .find(|&(i, p)| i != index && p.port_name.eq_ignore_ascii_case(name))
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::Ieee1284Id;

    fn printer(serial: Option<&str>, instance: &str) -> UsbPrinter {
        let id = serial.map(|s| Ieee1284Id::parse(&format!("MFG:Rongta;MDL:RP80;SN:{s};")));
        UsbPrinter::new(
            format!(
                r"\\?\usb#vid_0fe6&pid_811e#{instance}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            ),
            instance.to_string(),
            0x0FE6,
            0x811E,
            id.as_ref(),
        )
    }

    /// Mark printers that share a serial like `rongta_usb::enumerate` does.
    fn conflicted(mut p: UsbPrinter) -> UsbPrinter {
        p.serial_conflict = true;
        p.id = p.instance_id();
        p.port_name = p.id.port_name();
        p
    }

    #[test]
    fn single_printer_is_selected_without_selector() {
        let printers = [printer(Some("A1"), "5&1&0&1")];
        assert_eq!(select_index(&printers, Selector::Any), Ok(0));
    }

    #[test]
    fn several_printers_need_a_selector() {
        let printers = [
            printer(Some("A1"), "5&1&0&1"),
            printer(Some("B2"), "5&1&0&2"),
        ];
        let err = select_index(&printers, Selector::Any).unwrap_err();
        assert!(err.contains("2 printers connected"), "{err}");
        assert!(err.contains("--id serial:A1"), "{err}");
        assert!(err.contains("--id serial:B2"), "{err}");
        assert!(select_index(&[], Selector::Any).is_err());
    }

    #[test]
    fn port_names_compare_exactly() {
        let printers = [
            printer(Some("ab12"), "5&1&0&1"),
            printer(Some("AB12"), "5&1&0&2"),
        ];
        assert_eq!(
            select_index(&printers, Selector::Port("RongtaUSB PORT:SN-AB12")),
            Ok(1)
        );
        assert_eq!(
            select_index(&printers, Selector::Port("RongtaUSB PORT:SN-ab12")),
            Ok(0)
        );
        let err =
            select_index(&printers[..1], Selector::Port("RongtaUSB PORT:SN-AB12")).unwrap_err();
        assert!(err.contains("case-sensitive"), "{err}");
    }

    #[test]
    fn ids_and_tokens_select() {
        let printers = [printer(Some("A1"), "5&1&0&1"), printer(None, "5&1&0&2")];
        for wanted in ["serial:A1", "SN-A1", "instance:5&1&0&1", "ID-5&1&0&1"] {
            assert_eq!(
                select_index(&printers, Selector::Id(wanted)),
                Ok(0),
                "{wanted}"
            );
        }
        for wanted in ["instance:5&1&0&2", "ID-5&1&0&2"] {
            assert_eq!(
                select_index(&printers, Selector::Id(wanted)),
                Ok(1),
                "{wanted}"
            );
        }
        // Exact comparison: case matters for serials.
        assert!(select_index(&printers, Selector::Id("serial:a1")).is_err());
        assert!(select_index(&printers, Selector::Id("nonsense")).is_err());
    }

    #[test]
    fn shared_serial_is_refused_with_instance_hint() {
        let printers = [
            conflicted(printer(Some("0000"), "5&1&0&1")),
            conflicted(printer(Some("0000"), "5&1&0&2")),
        ];
        for wanted in ["serial:0000", "SN-0000"] {
            let err = select_index(&printers, Selector::Id(wanted)).unwrap_err();
            assert!(err.contains("2 printers report the serial"), "{err}");
            assert!(err.contains("instance:5&1&0&1"), "{err}");
            assert!(err.contains("instance:5&1&0&2"), "{err}");
        }
        assert_eq!(
            select_index(&printers, Selector::Id("instance:5&1&0&2")),
            Ok(1)
        );
    }

    #[test]
    fn duplicate_matches_are_ambiguous() {
        // enumerate() never returns this, but selection must not pick the
        // first of two identical records.
        let p = printer(Some("A1"), "5&1&0&1");
        let printers = [p.clone(), p];
        let err = select_index(&printers, Selector::Port("RongtaUSB PORT:SN-A1")).unwrap_err();
        assert!(err.contains("2 printers match"), "{err}");
        assert!(select_index(&printers, Selector::Id("serial:A1")).is_err());
    }

    #[test]
    fn selector_from_options() {
        assert_eq!(Selector::from_options(None, None), Ok(Selector::Any));
        assert_eq!(
            Selector::from_options(Some("p"), None),
            Ok(Selector::Port("p"))
        );
        assert_eq!(
            Selector::from_options(None, Some("i")),
            Ok(Selector::Id("i"))
        );
        assert!(Selector::from_options(Some("p"), Some("i")).is_err());
    }

    #[test]
    fn case_collisions_are_detected() {
        let printers = [
            printer(Some("ab12"), "5&1&0&1"),
            printer(Some("AB12"), "5&1&0&2"),
            printer(Some("C3"), "5&1&0&3"),
        ];
        assert_eq!(
            case_collision(&printers, 0).map(|p| p.port_name.as_str()),
            Some("RongtaUSB PORT:SN-AB12")
        );
        assert!(case_collision(&printers, 2).is_none());
        assert!(case_collision(&printers, 9).is_none());
    }
}
