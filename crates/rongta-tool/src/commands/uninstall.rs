//! `uninstall` and `monitor`.

use crate::cli::MonitorAction;
use crate::error::Outcome;
#[cfg(windows)]
use crate::error::require_admin;
#[cfg(windows)]
use crate::output::{out, warning};

#[cfg(windows)]
pub(crate) fn uninstall_command(monitor: bool) -> Outcome {
    for queue in rongta_driver::install::remove_all_queues()? {
        out!("removed queue {queue}");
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
    Ok(())
}

#[cfg(windows)]
pub(crate) fn print_monitor_removal(removal: rongta_driver::install::MonitorRemoval) {
    use rongta_driver::install::{FileRemoval, MONITOR_DLL, MONITOR_NAME};
    if removal.was_registered {
        out!("removed the {MONITOR_NAME} registration");
    } else {
        out!("{MONITOR_NAME} was not registered");
    }
    match removal.dll {
        FileRemoval::Deleted => out!("deleted {MONITOR_DLL}"),
        FileRemoval::NotPresent => {}
        FileRemoval::ScheduledForReboot => {
            out!("{MONITOR_DLL} is in use and will be deleted at the next reboot")
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn uninstall_command(_monitor: bool) -> Outcome {
    Err("removing the Windows printer driver is only possible on Windows".into())
}

/// Port monitor registration, through the shared `rongta-driver` helpers
/// (which refuse to run under WOW64 or on a mismatched architecture).
#[cfg(windows)]
pub(crate) fn monitor_command(action: &MonitorAction) -> Outcome {
    use rongta_driver::install::{
        check_architecture, monitor_registered, registered_monitor_dll, remove_monitor,
        MONITOR_DLL, MONITOR_NAME,
    };
    match action {
        MonitorAction::Uninstall => {
            require_admin()?;
            print_monitor_removal(remove_monitor()?);
            Ok(())
        }
        MonitorAction::Status => {
            let registered = monitor_registered()
                .map_err(|e| format!("cannot list the registered port monitors: {e}"))?;
            if registered {
                out!("{MONITOR_NAME} is registered");
            } else if let Some(dll) = registered_monitor_dll()
                .map_err(|e| format!("cannot list the registered port monitors: {e}"))?
            {
                out!(
                    "{MONITOR_NAME} is registered with another DLL (\"{dll}\"), most likely \
                     the vendor's monitor; this project's {MONITOR_DLL} is not registered"
                );
            } else {
                out!("{MONITOR_NAME} is not registered");
            }
            if let Err(e) = check_architecture() {
                warning!("{e}");
            }
            Ok(())
        }
    }
}

#[cfg(not(windows))]
pub(crate) fn monitor_command(_action: &MonitorAction) -> Outcome {
    Err("The monitor command requires Windows.".into())
}
