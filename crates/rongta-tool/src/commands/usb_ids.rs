//! `usb-ids` and `serial-flag`: which printers Windows and Wrongta handle.

#[cfg(any(windows, test))]
use rongta_usb::usb_ids::{OPT_IN_KEY, OPT_IN_VALUE};
#[cfg(any(windows, test))]
use rongta_usb::OptInError;

use crate::cli::{SerialFlagAction, UsbIdsAction};
use crate::error::Outcome;
#[cfg(windows)]
use crate::{
    error::require_admin,
    json::{object, Json},
    output::{self, out, warning},
};

#[cfg(any(windows, test))]
type UsbId = (u16, u16);

/// The stored list, for a command that is about to replace it. A list that
/// exists but is not used must not be replaced: nobody would know which IDs
/// were in it.
#[cfg(any(windows, test))]
pub(crate) fn list_to_change(stored: Result<Vec<UsbId>, OptInError>) -> Outcome<Vec<UsbId>> {
    stored.map_err(|e| {
        format!(
            "{e}. Nothing was changed. If you do not need the IDs in it, let an administrator \
             delete the value {OPT_IN_VALUE} in HKLM\\{OPT_IN_KEY} with the registry editor, then \
             run the command again"
        )
        .into()
    })
}

/// `ids` with one more or without one.
#[cfg(any(windows, test))]
fn changed(mut ids: Vec<UsbId>, action: &UsbIdsAction) -> Vec<UsbId> {
    match action {
        UsbIdsAction::List => {}
        UsbIdsAction::Add { usb_id } => {
            if !ids.contains(usb_id) {
                ids.push(*usb_id);
            }
        }
        UsbIdsAction::Remove { usb_id } => ids.retain(|id| id != usb_id),
    }
    ids
}

#[cfg(windows)]
pub(crate) fn usb_ids(action: Option<&UsbIdsAction>) -> Outcome {
    use rongta_usb::usb_ids::{format_usb_id, RONGTA_USB_PRINTER_IDS};

    let stored = rongta_usb::read_opted_in_usb_ids();
    let action = action.unwrap_or(&UsbIdsAction::List);
    if matches!(action, UsbIdsAction::List) {
        let problem = stored.as_ref().err().map(|e| {
            format!("{e}. Only Rongta's own USB IDs are handled until an administrator repairs it.")
        });
        if let Some(problem) = &problem {
            warning!("{problem}");
        }
        let ids = stored.unwrap_or_default();
        let own = RONGTA_USB_PRINTER_IDS.iter().map(|&id| (id, "built-in"));
        let allowed = ids.iter().map(|&id| (id, "administrator"));
        let list: Vec<Json> = own
            .chain(allowed)
            .map(|(id, by)| object! { "usb_id" => format_usb_id(id), "allowed_by" => by })
            .collect();
        output::document(object! { "usb_ids" => list, "list_problem" => problem });
        for &id in RONGTA_USB_PRINTER_IDS {
            out!("{}  Rongta, always handled", format_usb_id(id));
        }
        for &id in &ids {
            out!("{}  allowed by an administrator", format_usb_id(id));
        }
        return Ok(());
    }
    require_admin()?;
    let ids = changed(list_to_change(stored)?, action);
    rongta_driver::usb_opt_in::set_opted_in_ids(&ids)?;
    let shown: Vec<String> = ids.iter().map(|&id| format_usb_id(id)).collect();
    out!(
        "allowed USB IDs: {}",
        if shown.is_empty() {
            "none".to_string()
        } else {
            shown.join(" ")
        }
    );
    output::document(object! { "allowed_usb_ids" => shown });
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn usb_ids(_action: Option<&UsbIdsAction>) -> Outcome {
    Err("the USB ID list is only stored on Windows".into())
}

#[cfg(windows)]
pub(crate) fn serial_flag(action: &SerialFlagAction) -> Outcome {
    use rongta_driver::usbflags;

    let remove = matches!(action, SerialFlagAction::Remove);
    if remove {
        require_admin()?;
    }
    // Read from the registry, so no printer has to be connected.
    let models = usbflags::flag_keys().map_err(|e| format!("cannot read the USB flags: {e}"))?;
    if models.is_empty() {
        out!("IgnoreHWSerNum is not set for any RP332 model");
    }
    let mut list: Vec<Json> = Vec::new();
    for (vid, pid, rev) in models {
        let id = format!("{vid:04X}:{pid:04X} revision {rev:04X}");
        let set = if remove {
            let removed = usbflags::remove_ignore_serial(vid, pid, rev)
                .map_err(|e| format!("cannot remove IgnoreHWSerNum: {e}"))?;
            if removed {
                out!(
                    "IgnoreHWSerNum removed for {id}. Unplug and replug the printers (or \
                     restart Windows), then run install again."
                );
            } else {
                out!("IgnoreHWSerNum was not set for {id}");
            }
            false
        } else {
            let set = usbflags::ignore_serial_is_set(vid, pid, rev)
                .map_err(|e| format!("cannot read the USB flags: {e}"))?;
            out!(
                "IgnoreHWSerNum for {id}: {}",
                if set { "set" } else { "not set" }
            );
            set
        };
        list.push(object! {
            "usb_id" => format!("{vid:04X}:{pid:04X}"),
            "revision" => format!("{rev:04X}"),
            "serial_ignored" => set,
        });
    }
    output::document(object! { "models" => list });
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn serial_flag(_action: &SerialFlagAction) -> Outcome {
    Err("the USB serial number flag exists only on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_that_cannot_be_read_is_never_replaced() {
        let ids = vec![(0x04B8, 0x0202)];
        assert_eq!(list_to_change(Ok(ids.clone())), Ok(ids));
        for problem in [
            OptInError::Untrusted,
            OptInError::WrongType,
            OptInError::TooLarge,
            OptInError::Unreadable(5),
        ] {
            let message = list_to_change(Err(problem)).unwrap_err().message;
            assert!(message.contains("Nothing was changed"), "{message}");
            assert!(message.contains("IncludeUsbIds"), "{message}");
        }
    }

    #[test]
    fn ids_are_added_once_and_removed() {
        let (a, b) = ((0x04B8, 0x0202), (0x0A5F, 0x00DC));
        let add = |usb_id| UsbIdsAction::Add { usb_id };
        assert_eq!(changed(vec![a], &add(b)), [a, b]);
        assert_eq!(changed(vec![a, b], &add(b)), [a, b]);
        assert_eq!(
            changed(vec![a, b], &UsbIdsAction::Remove { usb_id: a }),
            [b]
        );
        assert_eq!(changed(vec![b], &UsbIdsAction::Remove { usb_id: a }), [b]);
    }
}
