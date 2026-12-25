//! Writes the administrator's USB ID opt-in list (see
//! `rongta_usb::usb_ids`): `REG_MULTI_SZ` `IncludeUsbIds` under
//! `HKLM\SOFTWARE\wrongta`, through the settings store's own writer
//! (`rongta_monreg::registry::save_opt_in_ids`). A missing key is created
//! with the store's descriptor (rongta-monreg STORE_SDDL: owner
//! Administrators, protected DACL, full control for SYSTEM and
//! Administrators, read for Users and ALL APPLICATION PACKAGES). An existing
//! key that anyone else owns or can write is refused and never re-secured,
//! the same behaviour as every other write to the store. The readers ignore
//! the list when the key's owner or DACL is anything else.

use rongta_usb::usb_ids::{check_opt_in, format_usb_id, OPT_IN_KEY, OPT_IN_VALUE};

/// Read the allowed USB IDs using the same checks as the tools.
pub fn opted_in_ids() -> Vec<(u16, u16)> {
    rongta_usb::opted_in_usb_ids()
}

/// Why the stored list is ignored, although it may hold IDs. [`opted_in_ids`]
/// is empty then, just as if no ID had ever been allowed.
pub fn ignored_list_warning() -> Option<String> {
    let reason = match rongta_monreg::registry::store_root_report() {
        Ok(None | Some((true, _))) => return None,
        Ok(Some((false, _))) => format!(
            r"accounts other than the administrators own or can change HKLM\{OPT_IN_KEY}"
        ),
        Err(e) => format!(r"HKLM\{OPT_IN_KEY} cannot be checked ({e})"),
    };
    Some(format!(
        "Any USB ID allowed with `wrongta-tool usb-ids add` is ignored, because {reason}. Only \
         Rongta's own USB IDs are handled."
    ))
}

/// Replace the stored list with `ids` (empty removes the value). Every ID
/// must pass `check_opt_in`. Needs an elevated administrator. The list is
/// read back through the readers' own checks before this returns Ok.
pub fn set_opted_in_ids(ids: &[(u16, u16)]) -> Result<(), String> {
    for &id in ids {
        check_opt_in(id)?;
    }
    rongta_monreg::registry::save_opt_in_ids(ids)
        .map_err(|e| format!(r"cannot write HKLM\{OPT_IN_KEY}\{OPT_IN_VALUE}: {e}"))?;
    let mut stored = opted_in_ids();
    let mut wanted = ids.to_vec();
    stored.sort_unstable();
    wanted.sort_unstable();
    wanted.dedup();
    if stored != wanted {
        return Err(format!(
            r"HKLM\{OPT_IN_KEY}\{OPT_IN_VALUE} was written but reads back as {:?}: check the key's owner and permissions",
            stored.iter().map(|&id| format_usb_id(id)).collect::<Vec<_>>()
        ));
    }
    Ok(())
}
