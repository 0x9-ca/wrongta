//! `uninstall` and `monitor`.

use crate::cli::MonitorAction;
use crate::error::Outcome;
#[cfg(windows)]
use crate::{
    ask::consent,
    error::{admin_hint, require_admin},
    json::{object, Json},
    output::{self, out, warning},
    queues::rongta_queues,
};

#[cfg(not(windows))]
pub(crate) fn uninstall(_monitor: bool, _yes: bool) -> Outcome {
    Err("removing the Windows printer driver is only possible on Windows".into())
}

#[cfg(windows)]
pub(crate) fn uninstall(monitor: bool, yes: bool) -> Outcome {
    if monitor {
        require_admin()?;
    }
    let mut queues = rongta_queues()?;
    queues.retain(|q| q.rongta);
    let mut failed = None;
    if queues.is_empty() {
        out!("no Rongta print queues to remove");
    } else {
        out!("These print queues and their Windows settings will be removed:");
        for queue in &queues {
            out!("  {}  ({})", queue.name, queue.ports);
        }
        consent("Remove them? [y/N] ", yes)?;
        let report = rongta_driver::install::remove_rongta_queues()?;
        for line in report.lines() {
            out!("{line}");
        }
        output::document(object! {
            "removed" => report.removed.clone(),
            "still_deleting" => report.pending.iter().map(|q| q.name.clone()).collect::<Vec<_>>(),
            "left_alone" => report.redirected.clone(),
            "failed" => report.failed.clone(),
        });
        if !report.complete() {
            failed = Some(admin_hint(
                "not every Rongta queue is gone. The lines above say why".into(),
            ));
        }
    }
    if monitor {
        print_monitor_removal(rongta_driver::install::remove_monitor()?);
    }
    // Uninstall never changes the USB flag by itself. Say when it is set.
    match rongta_driver::usbflags::flag_keys() {
        Ok(models) => {
            for (vid, pid, rev) in models {
                if rongta_driver::usbflags::ignore_serial_is_set(vid, pid, rev).unwrap_or(false) {
                    out!(
                        "Windows still ignores the serial number of USB ID {vid:04X}:{pid:04X} \
                         (IgnoreHWSerNum, revision {rev:04X}). Remove it with \
                         `wrongta-tool serial-flag remove` (elevated), then unplug and replug \
                         the printers."
                    );
                }
            }
        }
        Err(e) => warning!("cannot read the USB flags: {e}"),
    }
    out!("The drivers, the program files and the saved settings stay on this PC.");
    failed.map_or(Ok(()), Err)
}

#[cfg(windows)]
fn print_monitor_removal(removal: rongta_driver::install::MonitorRemoval) {
    use rongta_driver::install::{FileRemoval, MONITOR_DLL, MONITOR_NAME};
    if removal.was_registered {
        out!("removed the {MONITOR_NAME} registration");
    } else {
        out!("{MONITOR_NAME} was not registered");
    }
    let dll = match removal.dll {
        FileRemoval::Deleted => {
            out!("deleted {MONITOR_DLL}");
            "deleted"
        }
        FileRemoval::NotPresent => "not present",
        FileRemoval::ScheduledForReboot => {
            out!("{MONITOR_DLL} is in use and will be deleted at the next reboot");
            "deleted at the next restart"
        }
    };
    output::document(object! {
        "monitor" => object! { "was_registered" => removal.was_registered, "file" => dll },
    });
}

/// Port monitor registration, through the shared `rongta-driver` helpers
/// (which refuse to run under WOW64 or on a mismatched architecture).
#[cfg(windows)]
pub(crate) fn monitor(action: &MonitorAction) -> Outcome {
    use rongta_driver::install::{
        check_architecture, monitor_registered, registered_monitor_dll, remove_monitor,
        MONITOR_DLL, MONITOR_NAME,
    };
    match action {
        MonitorAction::Uninstall => {
            require_admin()?;
            print_monitor_removal(remove_monitor()?);
        }
        MonitorAction::Status => {
            let error = |e| format!("cannot list the registered port monitors: {e}");
            let registered = monitor_registered().map_err(error)?;
            let other = if registered {
                None
            } else {
                registered_monitor_dll().map_err(error)?
            };
            if registered {
                out!("{MONITOR_NAME} is registered");
            } else if let Some(dll) = &other {
                out!(
                    "{MONITOR_NAME} is registered with another DLL (\"{dll}\"), most likely \
                     the vendor's monitor; this project's {MONITOR_DLL} is not registered"
                );
            } else {
                out!("{MONITOR_NAME} is not registered");
            }
            output::document(object! {
                "registered" => registered, "other_dll" => other.map_or(Json::Null, Json::from),
            });
            if let Err(e) = check_architecture() {
                warning!("{e}");
            }
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn monitor(_action: &MonitorAction) -> Outcome {
    Err("The monitor command requires Windows.".into())
}
