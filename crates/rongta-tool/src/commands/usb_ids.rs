//! `usb-ids` and `serial-flag`: which printers Windows and Wrongta handle.

use crate::cli::{SerialFlagAction, UsbIdsAction};

#[cfg(not(windows))]
pub(crate) fn serial_flag_command(_action: &SerialFlagAction) -> Result<(), String> {
    Err("the USB serial number flag exists only on Windows".into())
}

#[cfg(windows)]
pub(crate) fn serial_flag_command(action: &SerialFlagAction) -> Result<(), String> {
    use rongta_driver::usbflags;
    // Read from the registry, so no printer has to be connected.
    let models = usbflags::flag_keys().map_err(|e| format!("cannot read the USB flags: {e}"))?;
    if models.is_empty() {
        println!("IgnoreHWSerNum is not set for any RP332 model");
        return Ok(());
    }
    for (vid, pid, rev) in models {
        let id = format!("{vid:04X}:{pid:04X} revision {rev:04X}");
        match action {
            SerialFlagAction::Status => {
                let set = usbflags::ignore_serial_is_set(vid, pid, rev)
                    .map_err(|e| format!("cannot read the USB flags: {e}"))?;
                let state = if set { "set" } else { "not set" };
                println!("IgnoreHWSerNum for {id}: {state}");
            }
            SerialFlagAction::Remove => {
                let removed = usbflags::remove_ignore_serial(vid, pid, rev)
                    .map_err(|e| format!("cannot remove IgnoreHWSerNum: {e}"))?;
                if removed {
                    println!(
                        "IgnoreHWSerNum removed for {id}. Unplug and replug the printers (or \
                         restart Windows), then run install again."
                    );
                } else {
                    println!("IgnoreHWSerNum was not set for {id}");
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn usb_ids_command(action: Option<&UsbIdsAction>) -> Result<(), String> {
    use rongta_driver::usb_opt_in::{opted_in_ids, set_opted_in_ids};
    use rongta_usb::usb_ids::{format_usb_id, RONGTA_USB_PRINTER_IDS};
    let mut ids = opted_in_ids();
    match action {
        None | Some(UsbIdsAction::List) => {
            for &id in RONGTA_USB_PRINTER_IDS {
                println!("{}  Rongta, always handled", format_usb_id(id));
            }
            for &id in &ids {
                println!("{}  allowed by an administrator", format_usb_id(id));
            }
            return Ok(());
        }
        Some(UsbIdsAction::Add { usb_id }) => {
            if !ids.contains(usb_id) {
                ids.push(*usb_id);
            }
        }
        Some(UsbIdsAction::Remove { usb_id }) => ids.retain(|x| x != usb_id),
    }
    set_opted_in_ids(&ids)?;
    let shown: Vec<String> = ids.iter().map(|&id| format_usb_id(id)).collect();
    println!(
        "allowed USB IDs: {}",
        if shown.is_empty() { "none".to_string() } else { shown.join(" ") }
    );
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn usb_ids_command(_action: Option<&UsbIdsAction>) -> Result<(), String> {
    Err("the USB ID list is only stored on Windows".into())
}
