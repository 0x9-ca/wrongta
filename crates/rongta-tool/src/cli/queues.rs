//! Options of the commands that work on Windows print queues.

use clap::{Args, Subcommand};
use rongta_driver::queues::QueueInfo;

use crate::error::Outcome;
use crate::queues::{find_queue, find_queue_on};

#[derive(Args)]
pub(crate) struct QueueSettingsArgs {
    #[command(flatten)]
    pub(crate) choice: QueueChoice,
    /// SETTING=OPTION to select, e.g. buzzer=V1, cut_mode=NoCut or
    /// drawer_kick=V0 (run without --set to list the options the queue
    /// offers). Repeatable.
    #[arg(long = "set", value_name = "SETTING=OPTION")]
    pub(crate) set: Vec<String>,
    /// Save the settings of one queue to a file (overwritten), or to stdout
    /// for `-`.
    #[arg(long, value_name = "FILE", conflicts_with_all = ["set", "import"])]
    pub(crate) export: Option<String>,
    /// Take the queue settings from a file that --export or `backup` made.
    /// Only differences are written, and a queue that lacks one of the
    /// options is not changed.
    #[arg(long, value_name = "FILE", conflicts_with = "set")]
    pub(crate) import: Option<String>,
    /// The queue's default for every user instead of your own settings.
    /// Showing and exporting it needs no elevation, changing it does.
    #[arg(long)]
    pub(crate) all_users: bool,
}

/// Which print queues a command works on.
#[derive(Args)]
#[group(required = true, multiple = false)]
pub(crate) struct QueueChoice {
    /// Name of the print queue, as `queues` lists it. Letter case only
    /// matters when two names differ in nothing else.
    queue: Option<String>,
    /// The Rongta queue on this Windows port instead of a name.
    #[arg(long, value_name = "USB001")]
    usb_port: Option<String>,
    /// Every Rongta queue of this PC, one after the other.
    #[arg(long)]
    all_queues: bool,
}

impl QueueChoice {
    pub(crate) fn is_all(&self) -> bool {
        self.all_queues
    }

    /// The names of the chosen queues as Windows writes them.
    pub(crate) fn names(&self, queues: &[QueueInfo]) -> Outcome<Vec<String>> {
        if let Some(name) = &self.queue {
            return Ok(vec![find_queue(queues, name)?.name.clone()]);
        }
        if let Some(port) = &self.usb_port {
            return Ok(vec![find_queue_on(queues, port)?.name.clone()]);
        }
        let all: Vec<String> = queues
            .iter()
            .filter(|q| q.rongta)
            .map(|q| q.name.clone())
            .collect();
        if all.is_empty() {
            return Err("no Rongta print queues installed".into());
        }
        Ok(all)
    }
}

/// The print queue that belongs to the chosen printer.
#[derive(Args)]
#[group(multiple = false)]
pub(crate) struct PrinterQueue {
    /// Name of the print queue. Only needed when the port of the printer has
    /// several Rongta queues, or for a network printer.
    #[arg(long, value_name = "QUEUE")]
    pub(crate) print_queue: Option<String>,
    /// Leave the settings of the print queue out.
    #[arg(long)]
    pub(crate) no_queue: bool,
}

#[derive(Subcommand)]
pub(crate) enum JobsAction {
    /// List the documents of one queue, or of all Rongta queues.
    List(OneQueue),
    /// Remove a document from its queue. One that is being printed can stop
    /// in the middle of a receipt.
    Cancel(JobChoice),
    /// Keep a document from printing. The documents behind it go on.
    Pause(JobChoice),
    /// Let a paused document print.
    Resume(JobChoice),
    /// Print a document again from its beginning. What was already printed
    /// comes out a second time.
    Restart(JobChoice),
}

#[derive(Args)]
pub(crate) struct JobChoice {
    /// Number of the document, as `jobs` lists it.
    #[arg(value_name = "NUMBER")]
    pub(crate) document: u32,
    #[command(flatten)]
    pub(crate) queue: OneQueue,
}

/// One print queue, by its name or its port.
#[derive(Args, Default)]
#[group(multiple = false)]
pub(crate) struct OneQueue {
    /// Name of the print queue, as `queues` lists it.
    queue: Option<String>,
    /// The Rongta queue on this Windows port instead of a name.
    #[arg(long, value_name = "USB001")]
    usb_port: Option<String>,
}

impl OneQueue {
    pub(crate) fn is_given(&self) -> bool {
        self.queue.is_some() || self.usb_port.is_some()
    }

    /// The name of the chosen queue as Windows writes it, `None` without a
    /// choice.
    pub(crate) fn name(&self, queues: &[QueueInfo]) -> Outcome<Option<String>> {
        let queue = match (&self.queue, &self.usb_port) {
            (Some(name), _) => find_queue(queues, name)?,
            (None, Some(port)) => find_queue_on(queues, port)?,
            (None, None) => return Ok(None),
        };
        Ok(Some(queue.name.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, Command};

    #[test]
    fn queue_settings_parses_queue_names_after_separator() {
        for name in ["--all-users", "Kitchen Receipt Printer"] {
            let cli = parse(&[
                "queue-settings",
                "--set",
                "buzzer=V1",
                "--set",
                "cut_mode=NoCut",
                "--all-users",
                "--",
                name,
            ])
            .unwrap();
            let Command::QueueSettings(args) = cli.command else {
                panic!("expected queue-settings");
            };
            assert_eq!(args.choice.queue.as_deref(), Some(name));
            assert_eq!(args.set, ["buzzer=V1", "cut_mode=NoCut"]);
            assert!(args.all_users);
        }
    }

    #[test]
    fn queue_settings_need_exactly_one_choice_of_queues() {
        let queues = ["Till", "Kitchen", "Office"].map(|name| QueueInfo {
            name: name.into(),
            ports: format!("USB00{}", name.len()),
            rongta: name != "Office",
        });
        let names = |args: &[&str]| match parse(&[&["queue-settings"], args].concat()) {
            Ok(cli) => match cli.command {
                Command::QueueSettings(args) => args.choice.names(&queues).unwrap(),
                _ => panic!("expected queue-settings"),
            },
            Err(_) => Vec::new(),
        };
        assert_eq!(names(&["till"]), ["Till"]);
        assert_eq!(names(&["--usb-port", "usb007"]), ["Kitchen"]);
        assert_eq!(names(&["--all-queues"]), ["Till", "Kitchen"]);
        // clap refuses these.
        assert!(names(&[]).is_empty());
        assert!(names(&["Till", "--all-queues"]).is_empty());
        assert!(names(&["Till", "--usb-port", "USB007"]).is_empty());
    }
}
