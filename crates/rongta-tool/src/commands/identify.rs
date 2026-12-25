//! `identify`: a receipt that tells which printer a queue reaches.

use crate::cli::QueueChoice;
use crate::error::Outcome;
#[cfg(windows)]
use rongta_usb::UsbPrinter;

#[cfg(windows)]
use crate::{
    ask::{ask, confirm, Answer},
    error::Failure,
    json::{object, Json},
    output::{self, note, out},
    queues::rongta_queues,
    target::usb_printers,
};

#[cfg(not(windows))]
pub(crate) fn identify(_choice: &QueueChoice, _yes: bool) -> Outcome {
    Err("printing through a Windows queue is only possible on Windows".into())
}

#[cfg(windows)]
pub(crate) fn identify(choice: &QueueChoice, yes: bool) -> Outcome {
    let queues = rongta_queues()?;
    let names = choice.names(&queues)?;
    let printers = usb_printers()?;
    let mut list = Vec::new();
    let mut failed = Vec::new();
    for name in names {
        let result = identify_one(&queues, &printers, &name, yes);
        list.push(object! {
            "queue" => &name,
            "sent" => result.as_ref().is_ok_and(|sent| *sent),
            "error" => result.as_ref().err().map(|f| f.message.clone()),
        });
        match result {
            Ok(_) => {}
            // Nobody can be asked about the next queue either.
            Err(failure) if failure.kind == crate::error::Kind::Usage => return Err(failure),
            Err(failure) => failed.push(failure.message),
        }
    }
    output::document(object! { "queues" => list.into_iter().collect::<Vec<Json>>() });
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("\n").into())
    }
}

/// Returns whether the receipt was sent. A "no" of the user is no error.
#[cfg(windows)]
fn identify_one(
    queues: &[rongta_driver::queues::QueueInfo],
    printers: &[UsbPrinter],
    name: &str,
    yes: bool,
) -> Outcome<bool> {
    let ports = queues
        .iter()
        .find(|q| q.name == name)
        .map_or("", |q| &q.ports);
    let found = ports.split(',').map(str::trim).find_map(|port| {
        printers
            .iter()
            .find(|p| {
                p.usb_port
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(port))
            })
            .map(|p| (port, p))
    });
    let Some((port, printer)) = found else {
        let mut message = format!("no connected printer is on the port of {name:?} ({ports})");
        for other in rongta_usb::not_allowed_printers().unwrap_or_default() {
            message.push_str(&format!("\n{}", other.hint()));
        }
        return Err(message.into());
    };
    if !yes {
        match ask(&question(name, port)) {
            Answer::Yes => {}
            Answer::No => {
                out!("Not printed.");
                return Ok(false);
            }
            Answer::NoTerminal => {
                return Err(Failure::usage(
                    "nothing was printed: this needs a confirmation, and there is no terminal to \
                     ask on. Add --yes to print without a question",
                ))
            }
        }
    }
    print_receipt(name, port, printer)?;
    Ok(true)
}

#[cfg(windows)]
fn question(queue: &str, port: &str) -> String {
    format!(
        "Print a \"which printer is this?\" receipt through queue {queue} (port {port})? [y/N] "
    )
}

/// Offer, and on yes print, the receipt for `queue` during an installation.
#[cfg(windows)]
pub(super) fn offer_receipt(queue: &str, port: &str, printer: &UsbPrinter) -> Outcome {
    if confirm(&question(queue, port)) {
        print_receipt(queue, port, printer)
    } else {
        out!("Not printed.");
        Ok(())
    }
}

#[cfg(windows)]
fn print_receipt(queue: &str, port: &str, printer: &UsbPrinter) -> Outcome {
    let data = rongta_driver::serials::identify_receipt(queue, port, printer);
    rongta_driver::install::print_raw(queue, "Which printer is this?", &data)?;
    note!("Sent to {queue}. The printer that prints it is the one this queue reaches.");
    Ok(())
}
