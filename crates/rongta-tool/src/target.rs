//! The printer a command acts on.
//!
//! [`Target`] is what the user chose with `--port`, `--id`, `--host`,
//! `--queue` or `--simulate`. A command that cannot use one of these options
//! refuses it ([`Accepts`]): an option that is silently ignored would let
//! the command act on another printer than the one named.

use rongta_app::net::{NetAddress, NetBackend};
use rongta_app::raw_queue::QueueBackend;
use rongta_app::sim::{demo_printers, Sim, SimBackend, SimState};
use rongta_app::{default_settings_dir, App, Backend, UsbBackend};
use rongta_driver::queues::QueueInfo;
use rongta_usb::{NotAllowedPrinter, UsbPrinter};

use crate::cli::Cli;
use crate::error::{Failure, Kind, Outcome};
use crate::select::{select_index, Selector};

/// Where a command sends its data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target<'a> {
    /// A printer on USB.
    Usb(Selector<'a>),
    /// `--simulate`: one made-up printer in place of the ones on USB.
    Simulated(SimState, Selector<'a>),
    /// `--host`: a printer on the network.
    Host(&'a NetAddress),
    /// `--queue`: through a Windows print queue. Nothing comes back.
    Queue(&'a str),
}

/// The options for the choice of a printer that a command can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Accepts {
    /// `--port` and `--id`.
    pub(crate) usb: bool,
    pub(crate) simulate: bool,
    pub(crate) host: bool,
    pub(crate) queue: bool,
}

impl Accepts {
    /// The command does not act on one printer.
    pub(crate) const NONE: Accepts = Accepts {
        usb: false,
        simulate: false,
        host: false,
        queue: false,
    };
    /// Lists printers.
    pub(crate) const LIST: Accepts = Accepts {
        simulate: true,
        ..Accepts::NONE
    };
    /// Needs a printer on USB.
    pub(crate) const USB: Accepts = Accepts {
        usb: true,
        ..Accepts::NONE
    };
    /// Works on the record or the saved settings of a printer.
    pub(crate) const PRINTER: Accepts = Accepts {
        usb: true,
        ..Accepts::LIST
    };
    /// Reads answers from the printer.
    pub(crate) const ANSWERS: Accepts = Accepts {
        host: true,
        ..Accepts::PRINTER
    };
    /// Only sends data.
    pub(crate) const DATA: Accepts = Accepts {
        queue: true,
        ..Accepts::ANSWERS
    };
}

impl<'a> Target<'a> {
    /// The choice in `cli`, checked against what the command called `name`
    /// accepts. All errors are usage errors, and nothing was touched yet.
    pub(crate) fn from_cli(cli: &'a Cli, name: &str, accepts: Accepts) -> Outcome<Self> {
        let given = [
            ("--port", cli.port.is_some(), accepts.usb),
            ("--id", cli.id.is_some(), accepts.usb),
            ("--simulate", cli.simulate.is_some(), accepts.simulate),
            ("--host", cli.host.is_some(), accepts.host),
            ("--queue", cli.queue.is_some(), accepts.queue),
        ];
        if let Some((option, ..)) = given.iter().find(|(_, given, usable)| *given && !usable) {
            // The help lists all of them, because clap has them for every
            // command alike.
            let usable = given.iter().filter(|(.., usable)| *usable);
            let usable: Vec<&str> = usable.map(|(option, ..)| *option).collect();
            let advice = match usable[..] {
                [] => "Leave the option out".to_string(),
                _ => format!("Leave the option out, or use {}", usable.join(" or ")),
            };
            return Err(Failure::usage(format!(
                "`{name}` cannot use {option}. Nothing was done. {advice}"
            )));
        }
        let selector = Selector::from_options(cli.port.as_deref(), cli.id.as_deref())?;
        // A selector may name the simulated printer, so that a script can be
        // tried as it is.
        let places: Vec<&str> = [
            (selector.is_explicit() && cli.simulate.is_none()).then_some("--port or --id"),
            cli.simulate.is_some().then_some("--simulate"),
            cli.host.is_some().then_some("--host"),
            cli.queue.is_some().then_some("--queue"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if places.len() > 1 {
            return Err(Failure::usage(format!(
                "choose one printer: {} cannot be used together",
                places.join(" and ")
            )));
        }
        Ok(match (cli.simulate, &cli.host, &cli.queue) {
            (Some(state), ..) => Target::Simulated(state, selector),
            (_, Some(address), _) => Target::Host(address),
            (.., Some(queue)) => Target::Queue(queue),
            _ => Target::Usb(selector),
        })
    }

    pub(crate) fn selector(&self) -> Selector<'a> {
        match self {
            Target::Usb(selector) | Target::Simulated(_, selector) => *selector,
            Target::Host(_) | Target::Queue(_) => Selector::Any,
        }
    }

    pub(crate) fn is_simulated(&self) -> bool {
        matches!(self, Target::Simulated(..))
    }

    /// Access to the printers this choice can mean.
    pub(crate) fn backend(&self) -> Outcome<Box<dyn Backend>> {
        Ok(match self {
            Target::Usb(_) => Box::new(UsbBackend),
            Target::Simulated(state, _) => {
                // The other demo printers would force every script to choose.
                let printers = demo_printers().into_iter().take(1).collect();
                Box::new(SimBackend::with(printers, Sim::new(*state)))
            }
            Target::Host(address) => Box::new(NetBackend::new([(*address).clone()])),
            Target::Queue(name) => queue_backend(name)?,
        })
    }

    /// The connected printers, without choosing one.
    pub(crate) fn printers(&self) -> Outcome<Vec<UsbPrinter>> {
        Ok(self.backend()?.printers()?)
    }

    /// The printer the user chose, or the only one there is.
    pub(crate) fn printer(&self) -> Outcome<UsbPrinter> {
        let mut printers = self.printers()?;
        let index = self.choose(&printers)?;
        Ok(printers.swap_remove(index))
    }

    /// The index of the chosen printer. When there is none, the message also
    /// names connected printers that no administrator has allowed yet.
    pub(crate) fn choose(&self, printers: &[UsbPrinter]) -> Outcome<usize> {
        select_index(printers, self.selector()).map_err(|failure| {
            self.not_allowed().iter().fold(failure, |failure, printer| {
                failure.with_hint(&printer.hint())
            })
        })
    }

    /// Connected printers that Wrongta knows but may not use yet.
    pub(crate) fn not_allowed(&self) -> Vec<NotAllowedPrinter> {
        match self {
            // The list only adds advice, so a failure to read it is no error.
            Target::Usb(_) => rongta_usb::not_allowed_printers().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// The Rongta queues of this PC. A simulated printer has none, whatever
    /// this PC has.
    pub(crate) fn queues(&self) -> Result<Vec<QueueInfo>, String> {
        match self {
            Target::Usb(_) if cfg!(windows) => crate::queues::rongta_queues(),
            _ => Ok(Vec::new()),
        }
    }

    /// The chosen printer, ready for one operation. Its saved settings are
    /// not loaded.
    pub(crate) fn device(&self, cli: &Cli) -> Outcome<Device> {
        let mut backend = self.backend()?;
        let printers = backend.printers()?;
        let index = self.choose(&printers)?;
        let mut app = App::new(default_settings_dir());
        app.timeout = cli.timeout();
        app.printers = printers;
        // Set directly: the per-port settings are not needed here.
        app.selected = Some(index);
        Ok(Device { app, backend })
    }
}

/// The printers on USB, for the commands that set up Windows.
#[cfg(windows)]
pub(crate) fn usb_printers() -> Result<Vec<UsbPrinter>, String> {
    UsbBackend.printers()
}

/// The way to a printer through its Windows queue. Only queues of a Rongta
/// driver: the printer behind another one would print the commands as text.
fn queue_backend(name: &str) -> Outcome<Box<dyn Backend>> {
    let queues = crate::queues::rongta_queues()?;
    let queue = crate::queues::find_queue(&queues, name)
        .map_err(|failure| Failure::new(Kind::NoPrinter, failure.message))?;
    Ok(Box::new(QueueBackend::new(queue.name.clone())))
}

/// A chosen printer and the way to reach it.
pub(crate) struct Device {
    pub(crate) app: App,
    pub(crate) backend: Box<dyn Backend>,
}

impl Device {
    /// Do one operation with the printer. Every error counts as "not ready"
    /// ([`Kind::NotReady`]), so check the data before.
    pub(crate) fn run<T>(
        &mut self,
        operation: impl FnOnce(&mut App, &mut dyn Backend) -> Result<T, String>,
    ) -> Outcome<T> {
        operation(&mut self.app, self.backend.as_mut())
            .map_err(|message| Failure::new(Kind::NotReady, message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::parse;

    fn target(args: &[&str], accepts: Accepts) -> Result<String, Failure> {
        let cli = parse(args).unwrap();
        Target::from_cli(&cli, "command", accepts).map(|target| format!("{target:?}"))
    }

    #[test]
    fn one_printer_is_chosen_in_one_way() {
        let all = Accepts::DATA;
        for (args, wanted) in [
            (&["init"][..], "Usb(Any)"),
            (&["init", "--port", "P"], "Usb(Port(\"P\"))"),
            (&["init", "--simulate", "ok"], "Simulated(Ok, Any)"),
            // A script can be tried with the selector it uses later.
            (
                &["init", "--simulate", "silent", "--id", "x"],
                "Simulated(Silent, Id(\"x\"))",
            ),
            (&["init", "--queue", "Till"], "Queue(\"Till\")"),
        ] {
            assert_eq!(target(args, all).unwrap(), wanted, "{args:?}");
        }
        assert!(target(&["init", "--host", "10.0.0.5"], all)
            .unwrap()
            .starts_with("Host("));
        for args in [
            &["--port", "P", "init", "--id", "x"][..],
            &["init", "--port", "P", "--host", "10.0.0.5"],
            &["init", "--id", "x", "--queue", "Till"],
            &["init", "--simulate", "ok", "--host", "10.0.0.5"],
            &["init", "--simulate", "ok", "--queue", "Till", "--id", "x"],
        ] {
            let failure = target(args, all).unwrap_err();
            assert_eq!(failure.kind, Kind::Usage, "{args:?}");
        }
    }

    #[test]
    fn an_option_the_command_cannot_use_is_refused() {
        for args in [
            &["init", "--port", "P"][..],
            &["init", "--id", "x"],
            &["init", "--simulate", "ok"],
            &["init", "--host", "10.0.0.5"],
            &["init", "--queue", "Till"],
        ] {
            let failure = target(args, Accepts::NONE).unwrap_err();
            assert_eq!(failure.kind, Kind::Usage, "{args:?}");
            assert!(failure.message.contains(args[1]), "{failure}");
            assert!(failure.message.contains("Nothing was done"), "{failure}");
        }
        assert!(target(&["init"], Accepts::NONE).is_ok());
        // Only options that would be accepted are suggested.
        let suggested = |accepts| {
            let failure = target(&["init", "--queue", "Till"], accepts).unwrap_err();
            failure.message.split_once("Leave the option out").unwrap().1.to_string()
        };
        assert_eq!(suggested(Accepts::NONE), "");
        assert_eq!(suggested(Accepts::PRINTER), ", or use --port or --id or --simulate");
        assert!(target(&["init", "--host", "10.0.0.5"], Accepts::PRINTER).is_err());
        assert!(target(&["init", "--queue", "Till"], Accepts::ANSWERS).is_err());
    }

    #[test]
    fn a_simulated_printer_stands_alone_and_has_no_queue_of_this_pc() {
        let cli = parse(&["init", "--simulate", "paper-out"]).unwrap();
        let target = Target::from_cli(&cli, "init", Accepts::DATA).unwrap();
        assert_eq!(target.printer().unwrap().id.to_string(), "serial:DEMO0001");
        assert_eq!(target.queues(), Ok(Vec::new()));
        let mut device = target.device(&cli).unwrap();
        let status = device
            .run(|app, backend| app.query_status(backend))
            .unwrap();
        assert!(status.paper.paper_end || status.offline.paper_end);
    }

    #[test]
    fn a_printer_that_does_not_answer_is_not_ready() {
        let cli = parse(&["status", "--simulate", "silent"]).unwrap();
        let target = Target::from_cli(&cli, "status", Accepts::ANSWERS).unwrap();
        let failure = target
            .device(&cli)
            .unwrap()
            .run(|app, backend| app.query_status(backend))
            .unwrap_err();
        assert_eq!(failure.kind, Kind::NotReady);
    }
}
