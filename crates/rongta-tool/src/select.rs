//! Choosing the printer a command acts on.
//!
//! Selection never guesses: an explicit `--port` or `--id` must match exactly
//! one connected printer, and without a selector there must be exactly one
//! printer. Every other case is an error that lists the candidates together
//! with the `--id` value that addresses each of them.

use rongta_usb::{DeviceId, UsbPrinter};

use crate::error::{Failure, Kind, Outcome};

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
    /// Build a selector from the CLI options. Giving both is an error (clap
    /// refuses it only when both stand on the same side of the command).
    pub fn from_options(port: Option<&'a str>, id: Option<&'a str>) -> Outcome<Self> {
        match (port, id) {
            (Some(_), Some(_)) => Err(Failure::usage("give either --port or --id, not both")),
            (Some(port), None) => Ok(Selector::Port(port)),
            (None, Some(id)) => Ok(Selector::Id(id)),
            (None, None) => Ok(Selector::Any),
        }
    }

    pub fn is_explicit(self) -> bool {
        self != Selector::Any
    }
}

/// The option that selects `id`, ready to be copied. An instance usually
/// contains `&`, which separates commands in `cmd` and PowerShell, so the
/// value is quoted. It cannot contain a quote, `%`, `$` or a backtick.
pub fn id_option(id: &DeviceId) -> String {
    format!("--id \"{id}\"")
}

/// One line describing a printer and how to address it.
pub fn describe(p: &UsbPrinter) -> String {
    let mut line = format!("{}  ({})", p.port_name, id_option(&p.id));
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

/// Why no printer was chosen.
enum Refusal {
    /// The printer is not connected.
    Missing(String),
    /// More than one printer can be meant.
    Unclear(String),
}

/// Index of the printer `selector` addresses in `printers`. Every error has
/// the kind [`Kind::NoPrinter`].
pub fn select_index(printers: &[UsbPrinter], selector: Selector<'_>) -> Outcome<usize> {
    find_index(printers, selector).map_err(|refusal| {
        let (Refusal::Missing(message) | Refusal::Unclear(message)) = refusal;
        Failure::new(Kind::NoPrinter, message)
    })
}

/// Whether the printer that `selector` addresses is not connected. False
/// when there is one, and also when several can be meant.
pub fn is_missing(printers: &[UsbPrinter], selector: Selector<'_>) -> bool {
    matches!(find_index(printers, selector), Err(Refusal::Missing(_)))
}

fn find_index(printers: &[UsbPrinter], selector: Selector<'_>) -> Result<usize, Refusal> {
    let all: Vec<&UsbPrinter> = printers.iter().collect();
    let matches: Vec<usize> = match selector {
        Selector::Any => {
            return match printers.len() {
                0 => Err(Refusal::Missing("no USB printer found".into())),
                1 => Ok(0),
                n => Err(Refusal::Unclear(format!(
                    "{n} printers connected, select one with --port or --id:{}",
                    candidate_list(&all)
                ))),
            };
        }
        Selector::Port(port) => {
            let matches: Vec<usize> = (0..printers.len())
                .filter(|&i| printers[i].port_name == port)
                .collect();
            if matches.is_empty() {
                return Err(Refusal::Missing(format!(
                    "no printer for port {port:?}{}{}",
                    port_hint(printers, port),
                    connected_suffix(&all)
                )));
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
                // them: say so instead of "not found". Windows and the
                // settings files ignore letter case, so two serials that
                // differ only in it are shared as well.
                let sharing: Vec<&UsbPrinter> = printers
                    .iter()
                    .filter(|p| {
                        p.serial_conflict
                            && p.serial_id().is_some_and(|sid| {
                                let token = parsed
                                    .as_ref()
                                    .map_or_else(|| wanted.to_string(), |id| id.normalized().token());
                                sid.token().eq_ignore_ascii_case(&token)
                            })
                    })
                    .collect();
                if !sharing.is_empty() {
                    return Err(Refusal::Unclear(format!(
                        "{} printers report the serial of {wanted:?} (letter case is ignored); \
                         select one by its USB instance instead:{}",
                        sharing.len(),
                        candidate_list(&sharing)
                    )));
                }
                return Err(Refusal::Missing(format!(
                    "no printer with identity {wanted:?}{}",
                    connected_suffix(&all)
                )));
            }
            matches
        }
    };
    match matches.as_slice() {
        &[index] => match silent_twin(printers, index, selector) {
            Some(message) => Err(Refusal::Unclear(message)),
            None => Ok(index),
        },
        _ => {
            let ambiguous: Vec<&UsbPrinter> = matches.iter().map(|&i| &printers[i]).collect();
            Err(Refusal::Unclear(format!(
                "{} printers match; select one by its USB instance:{}",
                ambiguous.len(),
                candidate_list(&ambiguous)
            )))
        }
    }
}

/// Why the printer at `index` cannot be chosen by its serial number, if so:
/// another printer of the same kind gave no serial number, so it may have the
/// same one. The instance always names one printer.
fn silent_twin(printers: &[UsbPrinter], index: usize, selector: Selector<'_>) -> Option<String> {
    let printer = &printers[index];
    let twin = printer.unanswered_twin(printers)?;
    // A port name is made from the serial number as well, if there is one.
    let by_serial = match selector {
        Selector::Id(wanted) => {
            matches!(wanted.parse(), Ok(DeviceId::Serial(_))) || wanted == printer.id.token()
        }
        Selector::Any | Selector::Port(_) => true,
    };
    by_serial.then(|| {
        format!(
            "another printer of this kind (USB instance {}) did not say its serial number, so it \
             may be the same one. Select the printer by its USB instance: {}",
            twin.instance,
            id_option(&printer.instance_id())
        )
    })
}

/// Advice for a `--port` value that is not a port name of ours.
fn port_hint(printers: &[UsbPrinter], port: &str) -> String {
    if let Some(p) = printers
        .iter()
        .find(|p| p.port_name.eq_ignore_ascii_case(port))
    {
        return format!(
            "\nport names are case-sensitive; did you mean {:?}?",
            p.port_name
        );
    }
    // Windows can give the number to another printer later, so it is only
    // translated, not accepted.
    let on_port: Vec<&UsbPrinter> = printers
        .iter()
        .filter(|p| {
            p.usb_port
                .as_deref()
                .is_some_and(|usb| usb.eq_ignore_ascii_case(port))
        })
        .collect();
    match on_port.as_slice() {
        [p] => format!(
            "\n{port} is the Windows port of this printer; use {}",
            id_option(&p.id)
        ),
        _ => String::new(),
    }
}

fn connected_suffix(all: &[&UsbPrinter]) -> String {
    if all.is_empty() {
        "\nno USB printer is connected".into()
    } else {
        format!("\nconnected printers:{}", candidate_list(all))
    }
}

/// Another connected printer whose port name is the same as that of
/// `printers[index]` or differs only in letter case.
///
/// The install command skips both printers. `--port` matches the exact
/// spelling, so it can still tell names apart that differ in letter case.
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

    /// The message of a refused choice.
    fn refused(printers: &[UsbPrinter], selector: Selector<'_>) -> String {
        let failure = select_index(printers, selector).unwrap_err();
        assert_eq!(failure.kind, Kind::NoPrinter);
        failure.message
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
        let err = refused(&printers, Selector::Any);
        assert!(err.contains("2 printers connected"), "{err}");
        assert!(err.contains("--id \"serial:A1\""), "{err}");
        assert!(err.contains("--id \"serial:B2\""), "{err}");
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
        let err = refused(&printers[..1], Selector::Port("RongtaUSB PORT:SN-AB12"));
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
            let err = refused(&printers, Selector::Id(wanted));
            assert!(err.contains("2 printers report the serial"), "{err}");
            assert!(err.contains("instance:5&1&0&1"), "{err}");
            assert!(err.contains("instance:5&1&0&2"), "{err}");
        }
        assert_eq!(
            select_index(&printers, Selector::Id("instance:5&1&0&2")),
            Ok(1)
        );
        // Both are connected, so nobody is told to look for a cable.
        let missing = |selector| is_missing(&printers, selector);
        assert!(!missing(Selector::Id("serial:0000")) && !missing(Selector::Any));
        assert!(!missing(Selector::Id("instance:5&1&0&2")));
        assert!(missing(Selector::Id("serial:0001")) && missing(Selector::Port("USB001")));
        assert!(is_missing(&[], Selector::Any));
    }

    #[test]
    fn duplicate_matches_are_ambiguous() {
        // enumerate() never returns this, but selection must not pick the
        // first of two identical records.
        let p = printer(Some("A1"), "5&1&0&1");
        let printers = [p.clone(), p];
        let err = refused(&printers, Selector::Port("RongtaUSB PORT:SN-A1"));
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
        let both = Selector::from_options(Some("p"), Some("i")).unwrap_err();
        assert_eq!(both.kind, Kind::Usage);
    }

    #[test]
    fn a_serial_shared_in_another_letter_case_counts_every_printer() {
        let printers = [
            conflicted(printer(Some("ab12"), "5&1&0&1")),
            conflicted(printer(Some("AB12"), "5&1&0&2")),
        ];
        for wanted in ["serial:ab12", "SN-AB12"] {
            let err = refused(&printers, Selector::Id(wanted));
            assert!(err.starts_with("2 printers report the serial"), "{err}");
        }
    }

    #[test]
    fn a_windows_port_is_translated_but_not_accepted() {
        let mut printers = [
            printer(Some("A1"), "5&1&0&1"),
            printer(Some("B2"), "5&1&0&2"),
        ];
        printers[1].usb_port = Some("USB003".into());
        let err = refused(&printers, Selector::Port("usb003"));
        assert!(err.contains("use --id \"serial:B2\""), "{err}");
        let err = refused(&printers, Selector::Port("USB004"));
        assert!(!err.contains("Windows port"), "{err}");
    }

    #[test]
    fn a_serial_is_not_trusted_next_to_a_printer_that_did_not_answer() {
        let mut silent = printer(None, "5&1&0&2");
        silent.id_query_failed = true;
        let printers = [printer(Some("A1"), "5&1&0&1"), silent];
        for selector in [
            Selector::Id("serial:A1"),
            Selector::Id("SN-A1"),
            Selector::Port("RongtaUSB PORT:SN-A1"),
        ] {
            let err = refused(&printers, selector);
            assert!(err.contains("--id \"instance:5&1&0&1\""), "{err}");
        }
        for wanted in ["instance:5&1&0&1", "ID-5&1&0&1"] {
            assert_eq!(select_index(&printers, Selector::Id(wanted)), Ok(0));
        }
        assert_eq!(
            select_index(&printers, Selector::Id("instance:5&1&0&2")),
            Ok(1)
        );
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
