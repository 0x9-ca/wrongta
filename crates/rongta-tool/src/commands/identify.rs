//! `identify`: a receipt that tells which printer a queue reaches.

#[cfg(windows)]
use rongta_usb::UsbPrinter;

#[cfg(windows)]
use crate::{ask::confirm, target::enumerate_printers};

#[cfg(not(windows))]
pub(crate) fn identify_command(_queue: &str) -> Result<(), String> {
    Err("printing through a Windows queue is only possible on Windows".into())
}

/// Offer, and on yes print, the identification receipt for `queue`.
#[cfg(windows)]
pub(crate) fn identify_queue(queue: &str, usb_port: &str, printer: &UsbPrinter) -> Result<(), String> {
    if !confirm(&format!(
        "Print a \"which printer is this?\" receipt through queue {queue} (port {usb_port})? [y/N] "
    )) {
        println!("Not printed.");
        return Ok(());
    }
    let data = rongta_driver::serials::identify_receipt(queue, usb_port, printer);
    rongta_driver::install::print_raw(queue, "Which printer is this?", &data)?;
    println!("Sent to {queue}. The printer that prints it is the one this queue reaches.");
    Ok(())
}

#[cfg(windows)]
pub(crate) fn identify_command(queue: &str) -> Result<(), String> {
    let queues = rongta_app::spooler::local_queues()
        .map_err(|e| format!("cannot list the print queues: {e}"))?;
    let (name, ports, _) = queues
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case(queue))
        .ok_or_else(|| format!("no local print queue named {queue}"))?;
    let printers = enumerate_printers()?;
    let found = ports.split(',').map(str::trim).find_map(|port| {
        printers
            .iter()
            .find(|p| p.usb_port.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(port)))
            .map(|p| (port, p))
    });
    let Some((usb_port, printer)) = found else {
        return Err(format!(
            "no connected printer is on the port of {name} ({ports})"
        ));
    };
    identify_queue(name, usb_port, printer)
}
