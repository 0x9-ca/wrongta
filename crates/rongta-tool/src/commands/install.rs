//! `install`: the driver, the program files and the print queues.

use rongta_driver::driver_files::{DriverAddOptions, DEFAULT_DRIVER_ADD};
#[cfg(any(windows, test))]
use rongta_driver::queues::QueueInfo;
#[cfg(any(windows, test))]
use rongta_usb::UsbPrinter;

#[cfg(windows)]
use super::identify::identify_queue;
#[cfg(windows)]
use crate::{
    ask::{confirm, interactive},
    select,
    target::usb_printers,
};
#[cfg(any(windows, test))]
use crate::output::warning;
#[cfg(windows)]
use crate::output::out;
use crate::error::Outcome;
#[cfg(windows)]
use crate::error::require_admin;

/// The driver-add choice: [`DEFAULT_DRIVER_ADD`] with the hidden option
/// applied.
pub(crate) fn driver_add_options(ui_plugin: bool) -> DriverAddOptions {
    DriverAddOptions {
        include_ui_plugin: DEFAULT_DRIVER_ADD.include_ui_plugin || ui_plugin,
    }
}

#[cfg(windows)]
pub(crate) fn install_command(include_ids: &[(u16, u16)], options: DriverAddOptions) -> Outcome {
    use rongta_driver::serials::{check_serials, explain};
    use rongta_driver::usbflags;
    require_admin()?;
    if !include_ids.is_empty() {
        let mut ids = super::usb_ids::list_to_change(rongta_usb::read_opted_in_usb_ids())?;
        for id in include_ids {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        rongta_driver::usb_opt_in::set_opted_in_ids(&ids)?;
    }
    let mut printers = usb_printers()?;
    // Skip every printer in a group whose port names collide when case is ignored.
    let colliding: Vec<String> = (0..printers.len())
        .filter(|&i| select::case_collision(&printers, i).is_some())
        .map(|i| printers[i].port_name.clone())
        .collect();
    printers.retain(|p| !colliding.contains(&p.port_name));
    // Queues only for Rongta's own model and the IDs an administrator
    // allowed (usb-ids). The serial flag stays limited to Rongta's own.
    let opted_in = rongta_usb::opted_in_usb_ids();
    for p in printers
        .iter()
        .filter(|p| !rongta_usb::usb_ids::is_handled(p.vid, p.pid, &opted_in))
    {
        out!(
            "skipped {:04X}:{:04X} at {}: not Rongta's own model, allow it with \
             wrongta-tool usb-ids add {:04X}:{:04X} if it is a known receipt printer",
            p.vid, p.pid, p.instance, p.vid, p.pid
        );
    }
    printers.retain(|p| rongta_usb::usb_ids::is_handled(p.vid, p.pid, &opted_in));

    // Printers Windows cannot tell apart by serial number: their queues
    // follow the USB sockets. Explain, ask, and change the Windows flag
    // only on yes.
    let checks = check_serials(&printers);
    for check in &checks {
        out!("{}", explain(check).trim_end());
        let Some(revision) = check.revision else {
            out!("The USB revision of these printers is unknown or differs, so the flag is not offered.");
            continue;
        };
        let set = usbflags::ignore_serial_is_set(check.vid, check.pid, revision)
            .map_err(|e| format!("cannot read the USB flags: {e}"))?;
        if set {
            out!(
                "IgnoreHWSerNum is already set for {:04X}:{:04X}. If Windows still shows the old \
                 instances, unplug and replug the printers.",
                check.vid, check.pid
            );
        } else if confirm(&format!(
            "Queues for these printers will belong to USB sockets. Existing queues for this model \
             may stay on a port without a printer. The next run of `install` will offer to move \
             them to compatible printers without queues. Set IgnoreHWSerNum for USB ID \
             {:04X}:{:04X} only? [y/N] ",
            check.vid, check.pid
        )) {
            usbflags::set_ignore_serial(check.vid, check.pid, revision)
                .map_err(|e| format!("cannot set IgnoreHWSerNum: {e}"))?;
            out!(
                "IgnoreHWSerNum set for {:04X}:{:04X}. Unplug and replug these printers (or \
                 restart Windows), then run install again. Nothing else was installed.",
                check.vid, check.pid
            );
            return Ok(());
        } else {
            out!("Left unchanged. The queues will follow the USB sockets.");
        }
    }

    if interactive() && !printers.is_empty() {
        if let Err(e) = offer_local_queue_moves(&printers) {
            warning!("Windows could not determine which queues to offer ({e}).");
        }
    }

    let report = rongta_driver::install::install_all_with(&printers, options);
    out!("{}", report.summary().trim_end());
    // With socket-bound queues, let the user check which printer each
    // queue reaches. Every print is asked for first.
    if !checks.is_empty() {
        let queues = rongta_app::spooler::local_queues().unwrap_or_else(|e| {
            warning!("Windows could not list the queues for identification ({e}).");
            Vec::new()
        });
        for printer in printers.iter().filter(|p| {
            checks
                .iter()
                .any(|c| c.vid == p.vid && c.pid == p.pid)
        }) {
            let Some(usb_port) = printer.usb_port.as_deref() else {
                continue;
            };
            for (queue, ports, _) in &queues {
                if ports.split(',').any(|p| p.trim().eq_ignore_ascii_case(usb_port)) {
                    identify_queue(queue, usb_port, printer)?;
                }
            }
        }
    }
    if !colliding.is_empty() {
        return Err(format!(
            "no queue was created for {}: their port names differ only in letter case",
            colliding.join(", ")
        )
        .into());
    }
    if report.ok() {
        Ok(())
    } else {
        Err("installation finished with errors".into())
    }
}

/// `install --check-only`: the installer's checks, read-only.
#[cfg(windows)]
pub(crate) fn check_only_command(include_ids: &[(u16, u16)], options: DriverAddOptions) -> Outcome {
    if !include_ids.is_empty() {
        out!(
            "CHECK include-id: SKIPPED --check-only stores no USB IDs; the allowed IDs come from \
             usb-ids"
        );
    }
    let printers = usb_printers()?;
    let (report, passed) = rongta_driver::install::check_only(&printers, options);
    out!("{}", report.trim_end());
    if passed {
        Ok(())
    } else {
        Err("the checks found failures; nothing was changed".into())
    }
}

#[cfg(not(windows))]
pub(crate) fn check_only_command(_include_ids: &[(u16, u16)], _options: DriverAddOptions) -> Outcome {
    Err("the install checks are only possible on Windows".into())
}

#[cfg(not(windows))]
pub(crate) fn install_command(_include_ids: &[(u16, u16)], _options: DriverAddOptions) -> Outcome {
    Err("installing the Windows printer driver is only possible on Windows".into())
}

#[cfg(windows)]
pub(crate) fn offer_local_queue_moves(printers: &[UsbPrinter]) -> Result<(), String> {
    use rongta_driver::install::{
        list_local_queues_with_drivers, list_unmatched_usb_queues, spooler_lists_usb_port,
    };

    let unmatched = list_unmatched_usb_queues()?;
    if !unmatched.is_empty() {
        offer_queue_moves(
            printers,
            &unmatched,
            &mut list_local_queues_with_drivers()?,
            spooler_lists_usb_port,
            confirm,
            move_confirmed_queue,
        );
    }
    Ok(())
}

#[cfg(any(windows, test))]
pub(crate) fn offer_queue_moves(
    printers: &[UsbPrinter],
    unmatched: &[QueueInfo],
    queues: &mut [(QueueInfo, String)],
    mut lists_port: impl FnMut(&str) -> Result<bool, String>,
    mut ask: impl FnMut(&str) -> bool,
    mut move_queue: impl FnMut(&str, &str, &UsbPrinter) -> Result<(), String>,
) {
    let mut failed = std::collections::HashSet::new();
    for printer in printers {
        let Some(port) = printer.usb_port.as_deref() else {
            continue;
        };
        if queues.iter().any(|(q, _)| q.uses_port(port)) {
            continue;
        }
        let listed = match lists_port(port) {
            Ok(listed) => listed,
            Err(e) => {
                warning!("{e}");
                continue;
            }
        };
        for (queue, driver) in queues.iter_mut() {
            if failed.contains(&queue.name)
                || !unmatched.contains(queue)
                || rongta_driver::queues::check_queue_move(
                    queue,
                    driver,
                    &queue.ports,
                    printer,
                    listed,
                )
                .is_err()
            {
                continue;
            }
            let identity = match printer.serial.as_deref() {
                Some(s) if !printer.serial_conflict && !s.trim().is_empty() => {
                    format!("serial number {s:?}")
                }
                _ => format!("instance {:?}", printer.instance),
            };
            if ask(&format!(
                "Windows could not match queue {:?} on {} to a connected printer. \
                 Answer no if its own printer is only switched off or unplugged. \
                 After the move, jobs waiting in the queue will print on the new printer. \
                 Move this queue to {port} for the printer with {identity}? [y/N] ",
                queue.name, queue.ports
            )) {
                match move_queue(&queue.name, &queue.ports, printer) {
                    Ok(()) => queue.ports = port.to_owned(),
                    Err(e) => {
                        failed.insert(queue.name.clone());
                        warning!("The queue move failed. {e}");
                    }
                }
                break;
            }
        }
    }
}

#[cfg(windows)]
pub(crate) fn move_confirmed_queue(name: &str, expected: &str, printer: &UsbPrinter) -> Result<(), String> {
    use rongta_driver::install::{
        list_local_queues_with_drivers, list_unmatched_usb_queues, move_queue_to_usb_port,
    };

    // A printer can be reconnected while the prompt is open.
    let port = printer
        .usb_port
        .as_deref()
        .ok_or("The printer has no USB port.")?;
    if !usb_printers()?.contains(printer)
        || !list_unmatched_usb_queues()?.iter().any(|q| q.name == name && q.ports == expected)
        || list_local_queues_with_drivers()?.iter().any(|(q, _)| q.uses_port(port))
    {
        return Err("The printer or queue assignment changed. Run `install` again.".into());
    }
    move_queue_to_usb_port(name, expected, printer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{parse, Cli, Command};
    use clap::CommandFactory;

    #[test]
    fn only_free_ports_and_compatible_unmoved_queues_are_offered() {
        let printer = |port: &str| {
            let mut p = UsbPrinter::new(String::new(), "instance".into(), 0x0fe6, 0x811e, None);
            p.usb_port = Some(port.into());
            p
        };
        let printers = [
            printer("USB001"),
            printer("USB002"),
            printer("USB003"),
            printer("USB004"),
            printer("USB005"),
        ];
        let driver = rongta_driver::DriverVariant::for_model(
            &rongta_driver::models::model_for_printer(&printers[0]),
        ).name;
        let other = rongta_driver::DRIVER_VARIANTS.iter().find(|v| v.name != driver).unwrap();
        let queue = |port: &str| QueueInfo {
            name: format!("test-{port}"),
            ports: port.into(),
            rongta: true,
        };
        let unmatched = [queue("USB010"), queue("USB011")];
        let mut queues = [
            (unmatched[0].clone(), other.name.to_owned()),
            (unmatched[1].clone(), driver.to_owned()),
            (queue("USB012, usb001"), driver.to_owned()),
        ];
        let ports = ["USB001", "USB003", "USB004", "USB005"].map(String::from);
        let mut questions = Vec::new();
        offer_queue_moves(
            &printers,
            &unmatched,
            &mut queues,
            |port| Ok(ports.iter().any(|p| p.eq_ignore_ascii_case(port))),
            |question| {
                questions.push(question.to_owned());
                questions.len() > 1
            },
            |name, expected, p| {
                assert_eq!(name, unmatched[1].name);
                assert_eq!(expected, "USB011");
                assert_eq!(p.usb_port.as_deref(), Some("USB004"));
                Ok(())
            },
        );
        assert_eq!(questions.len(), 2);
        for (question, port) in questions.iter().zip(["USB003", "USB004"]) {
            assert!(question.contains(port));
            assert!(question.contains(&unmatched[1].name));
            assert!(question.contains("instance"));
            assert!(question.contains("switched off or unplugged"));
            assert!(question.contains(
                "After the move, jobs waiting in the queue will print on the new printer."
            ));
            assert!(question.ends_with("[y/N] "));
        }
        assert_eq!(queues[1].0.ports, "USB004");
    }

    #[test]
    fn port_and_move_errors_leave_other_printers_eligible() {
        let printers = ["USB001", "USB002", "USB003"].map(|port| {
            let mut printer = UsbPrinter::new(String::new(), "instance".into(), 0x0fe6, 0x811e, None);
            printer.usb_port = Some(port.into());
            printer
        });
        let model = rongta_driver::models::model_for_printer(&printers[0]);
        let driver = rongta_driver::DriverVariant::for_model(&model).name;
        let unmatched = ["USB010", "USB011"].map(|port| QueueInfo {
            name: format!("test-{port}"),
            ports: port.into(),
            rongta: true,
        });
        let mut queues = unmatched.clone().map(|q| (q, driver.to_owned()));
        let mut attempts = Vec::new();
        offer_queue_moves(
            &printers,
            &unmatched,
            &mut queues,
            |port| match port {
                "USB001" => Err("The spooler is unavailable.".into()),
                _ => Ok(true),
            },
            |_| true,
            |_, source, printer| {
                attempts.push((source.to_owned(), printer.usb_port.clone().unwrap()));
                if source == "USB010" {
                    return Err("The queue assignment changed.".into());
                }
                Ok(())
            },
        );
        assert_eq!(
            attempts,
            [("USB010".into(), "USB002".into()), ("USB011".into(), "USB003".into())]
        );
        assert_eq!(queues[0].0.ports, "USB010");
        assert_eq!(queues[1].0.ports, "USB003");
    }

    #[test]
    fn hidden_driver_add_options() {
        let options = |args: &[&str]| match parse(args).unwrap().command {
            Command::Install { ui_plugin, .. } => driver_add_options(ui_plugin),
            _ => panic!("not install"),
        };
        assert_eq!(options(&["install"]), DEFAULT_DRIVER_ADD);
        assert_eq!(
            options(&["install", "--ui-plugin"]),
            DriverAddOptions {
                include_ui_plugin: true,
            }
        );
        // The removed method switch is an error now.
        assert!(parse(&["install", "--driver-add-method", "ex-copy-new-files"]).is_err());
        let mut command = Cli::command();
        let install = command.find_subcommand_mut("install").unwrap();
        let help = install.render_long_help().to_string();
        assert!(help.contains("include-id"), "{help}");
        assert!(!help.contains("ui-plugin"), "{help}");
        assert!(!help.contains("check-only"), "{help}");
        match parse(&["install", "--check-only"]).unwrap().command {
            Command::Install { check_only, ui_plugin, .. } => assert!(check_only && !ui_plugin),
            _ => panic!("not install"),
        }
    }
}
