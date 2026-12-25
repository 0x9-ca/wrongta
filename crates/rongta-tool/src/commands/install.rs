//! `install`: the driver, the program files and the print queues.

use rongta_driver::driver_files::{DriverAddOptions, DEFAULT_DRIVER_ADD};
use rongta_driver::report::InstallOptions;
#[cfg(any(windows, test))]
use rongta_driver::{queues::QueueInfo, report::InstallReport};
#[cfg(any(windows, test))]
use rongta_usb::UsbPrinter;

use crate::cli::InstallArgs;
use crate::error::Outcome;
#[cfg(any(windows, test))]
use crate::output::warning;
#[cfg(windows)]
use crate::{
    ask::{confirm, interactive},
    commands::identify::offer_receipt,
    error::require_admin,
    json::object,
    output::{self, detail, out},
    select,
    target::usb_printers,
};

impl InstallArgs {
    /// What the installer is asked to do: [`DEFAULT_DRIVER_ADD`] with the
    /// hidden option applied, and the options for unattended runs.
    pub(crate) fn options(&self) -> InstallOptions {
        InstallOptions {
            driver: DriverAddOptions {
                include_ui_plugin: DEFAULT_DRIVER_ADD.include_ui_plugin || self.ui_plugin,
            },
            non_interactive: self.non_interactive,
            expected_printers: self.expect_printers,
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn install(args: &InstallArgs) -> Outcome {
    let _ = args.options();
    Err(if args.check_only {
        "the install checks are only possible on Windows"
    } else {
        "installing the Windows printer driver is only possible on Windows"
    }
    .into())
}

#[cfg(windows)]
pub(crate) fn install(args: &InstallArgs) -> Outcome {
    if args.check_only {
        return check_only(args);
    }
    require_admin()?;
    if !args.include_id.is_empty() {
        let mut ids = super::usb_ids::list_to_change(rongta_usb::read_opted_in_usb_ids())?;
        for id in &args.include_id {
            if !ids.contains(id) {
                ids.push(*id);
            }
        }
        rongta_driver::usb_opt_in::set_opted_in_ids(&ids)?;
    }
    let options = args.options();
    let may_ask = options.may_ask(interactive());
    let mut printers = usb_printers()?;
    let not_allowed = rongta_usb::not_allowed_printers().unwrap_or_default();
    for printer in &not_allowed {
        warning!("{}", printer.hint());
    }
    // Skip every printer in a group whose port names collide when case is ignored.
    let colliding: Vec<String> = (0..printers.len())
        .filter(|&i| select::case_collision(&printers, i).is_some())
        .map(|i| printers[i].port_name.clone())
        .collect();
    printers.retain(|p| !colliding.contains(&p.port_name));

    // Printers Windows cannot tell apart by serial number: their queues
    // follow the USB sockets.
    let checks = rongta_driver::serials::check_serials(&printers);
    for check in &checks {
        offer_serial_flag(check, may_ask)?;
    }
    if may_ask && !printers.is_empty() {
        if let Err(e) = offer_local_queue_moves(&printers) {
            warning!("Windows could not determine which queues to offer ({e}).");
        }
    }

    let report = rongta_driver::install::install_all_with_options(&printers, &options);
    print_report(&report);
    if printers.is_empty() && colliding.is_empty() && report.ok() {
        // The hint about a connected printer already says what to do.
        warning!(
            "No supported printer is connected, so no print queue was created. {}",
            if not_allowed.is_empty() {
                "Connect the printer, switch it on, then run install again."
            } else {
                "Allow the USB device named above if it is the printer, then run install again."
            }
        );
    }
    // With socket-bound queues, let the user check which printer each
    // queue reaches. Every print is asked for first.
    if may_ask && !checks.is_empty() {
        offer_receipts(&printers, &checks);
    }
    if let Some(notice) = rongta_app::elevate::run_account().ok().and_then(|a| a.notice()) {
        warning!("{notice}");
    }
    verdict(&report, &printers, &colliding)
}

/// Print the result: what is installed on stdout, everything that needs
/// attention on stderr.
#[cfg(windows)]
fn print_report(report: &InstallReport) {
    for driver in &report.drivers {
        out!("driver: {driver}");
    }
    for driver in &report.kept_drivers {
        out!("Driver {driver} was already installed and was kept.");
    }
    for queue in &report.queues {
        out!("queue: {queue}");
    }
    for warning in &report.warnings {
        warning!("{warning}");
    }
    for error in &report.errors {
        detail!("error: {error}");
    }
    output::document(object! {
        "drivers" => report.drivers.clone(),
        "kept_drivers" => report.kept_drivers.clone(),
        "queues" => report.queues.clone(),
        "kept_queues" => report.kept_queues.clone(),
        "driver_refused" => report.driver_refused,
        "errors" => report.errors.clone(),
    });
}

/// The error of a run that did not install what it should have. Without a
/// printer the run has only added the drivers in advance, which is fine.
#[cfg(any(windows, test))]
fn verdict(report: &InstallReport, printers: &[UsbPrinter], colliding: &[String]) -> Outcome {
    if !report.ok() {
        return Err("installation finished with errors".into());
    }
    if !colliding.is_empty() {
        return Err(format!(
            "no queue was created for {}: their port names differ only in letter case",
            colliding.join(", ")
        )
        .into());
    }
    let supported = printers
        .iter()
        .filter(|p| rongta_driver::models::unsupported_model(p).is_none())
        .count();
    if supported > 0 && report.queues.is_empty() {
        return Err(format!(
            "no print queue was created, although {supported} supported printer(s) are connected"
        )
        .into());
    }
    Ok(())
}

/// Explain printers without a serial number of their own, and offer to tell
/// Windows. The flag is only changed on a yes.
#[cfg(windows)]
fn offer_serial_flag(check: &rongta_driver::serials::SerialCheck, may_ask: bool) -> Outcome {
    use rongta_driver::serials::{explain_with_flag, SerialFlag};
    use rongta_driver::usbflags;

    let set = match check.revision {
        Some(revision) => usbflags::ignore_serial_is_set(check.vid, check.pid, revision)
            .map_err(|e| format!("cannot read the USB flags: {e}"))?,
        None => false,
    };
    if set {
        out!("{}", explain_with_flag(check, SerialFlag::Set).trim_end());
        out!("If Windows still shows the old instances, unplug and replug the printers.");
        return Ok(());
    }
    out!("{}", explain_with_flag(check, SerialFlag::NotSet).trim_end());
    if !check.flag_would_help {
        return Ok(());
    }
    let Some(revision) = check.revision else {
        out!("The USB revision of these printers is unknown or differs, so the flag is not offered.");
        return Ok(());
    };
    let question = format!(
        "Queues for these printers will belong to USB sockets. Existing queues for this model may \
         stay on a port without a printer. The next run of `install` will offer to move them to \
         compatible printers without queues. Set IgnoreHWSerNum for USB ID {:04X}:{:04X} only? \
         [y/N] ",
        check.vid, check.pid
    );
    if !may_ask || !confirm(&question) {
        out!("Left unchanged. The queues will follow the USB sockets.");
        return Ok(());
    }
    usbflags::set_ignore_serial(check.vid, check.pid, revision)
        .map_err(|e| format!("cannot set IgnoreHWSerNum: {e}"))?;
    out!("IgnoreHWSerNum set for {:04X}:{:04X}.", check.vid, check.pid);
    // Nothing is installed yet, so this must not look like a finished run.
    Err("the installation is not finished: unplug and replug these printers (or restart Windows), \
         then run install again"
        .into())
}

/// Offer a receipt for the queue of every printer that `checks` is about.
#[cfg(windows)]
fn offer_receipts(printers: &[UsbPrinter], checks: &[rongta_driver::serials::SerialCheck]) {
    let queues = crate::queues::rongta_queues().unwrap_or_else(|e| {
        warning!("Windows could not list the queues for identification ({e}).");
        Vec::new()
    });
    for printer in printers
        .iter()
        .filter(|p| checks.iter().any(|c| c.vid == p.vid && c.pid == p.pid))
    {
        let Some(port) = printer.usb_port.as_deref() else {
            continue;
        };
        for queue in queues.iter().filter(|q| q.uses_port(port)) {
            // The installation itself worked, whatever happens here.
            if let Err(e) = offer_receipt(&queue.name, port, printer) {
                warning!("the receipt for queue {:?} was not printed: {e}", queue.name);
            }
        }
    }
}

/// `install --check-only`: the installer's checks, read-only.
#[cfg(windows)]
fn check_only(args: &InstallArgs) -> Outcome {
    if !args.include_id.is_empty() {
        out!(
            "CHECK include-id: SKIPPED --check-only stores no USB IDs; the allowed IDs come from \
             usb-ids"
        );
    }
    let printers = usb_printers()?;
    let (report, passed) =
        rongta_driver::install::check_only(&printers, args.options().driver);
    out!("{}", report.trim_end());
    output::document(object! {
        "passed" => passed,
        "checks" => report.trim_end().lines().map(String::from).collect::<Vec<_>>(),
    });
    if passed {
        Ok(())
    } else {
        Err("the checks found failures; nothing was changed".into())
    }
}

#[cfg(windows)]
fn offer_local_queue_moves(printers: &[UsbPrinter]) -> Result<(), String> {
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
fn offer_queue_moves(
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
fn move_confirmed_queue(name: &str, expected: &str, printer: &UsbPrinter) -> Result<(), String> {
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
            Command::Install(args) => args.options(),
            _ => panic!("not install"),
        };
        assert_eq!(options(&["install"]), InstallOptions::default());
        assert_eq!(options(&["install"]).driver, DEFAULT_DRIVER_ADD);
        let unattended = options(&["install", "--non-interactive", "--expect-printers", "2"]);
        assert!(!unattended.may_ask(true));
        assert_eq!(unattended.expected_printers, Some(2));
        assert_eq!(
            options(&["install", "--ui-plugin"]).driver,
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
            Command::Install(args) => assert!(args.check_only && !args.ui_plugin),
            _ => panic!("not install"),
        }
    }

    #[test]
    fn a_run_that_installed_less_than_it_should_fails() {
        let printer = |model: &str| {
            let id = rongta_usb::Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};"));
            UsbPrinter::new(String::new(), "instance".into(), 0x0fe6, 0x811e, Some(&id))
        };
        let receipt = [printer("RP332")];
        let report = |queues: &[&str], errors: &[&str]| InstallReport {
            queues: queues.iter().map(|q| q.to_string()).collect(),
            errors: errors.iter().map(|e| e.to_string()).collect(),
            ..InstallReport::default()
        };
        assert_eq!(verdict(&report(&["Till"], &[]), &receipt, &[]), Ok(()));
        // Drivers in advance, or a printer that no driver fits.
        assert_eq!(verdict(&report(&[], &[]), &[], &[]), Ok(()));
        let impact = rongta_driver::MODELS.iter().find(|m| m.impact).unwrap();
        assert_eq!(verdict(&report(&[], &[]), &[printer(impact.name)], &[]), Ok(()));

        assert!(verdict(&report(&[], &[]), &receipt, &[]).is_err());
        assert!(verdict(&report(&["Till"], &["failed"]), &receipt, &[]).is_err());
        assert!(verdict(&report(&["Till"], &[]), &receipt, &["Port".into()]).is_err());
    }
}
