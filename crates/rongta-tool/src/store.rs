//! The port monitor's per-port settings store
//! (`HKLM\...\Monitors\RongtaUSB Printer Monitor\Ports\<port>\Settings`).
//!
//! The OEM property page edits this store. When a printer is selected, the
//! stored values that changed since the user last saved the port's profile
//! are merged over it (see `rongta_app::registry_overrides`), so property
//! page edits are picked up while a user without administrator rights, who
//! cannot write the store, keeps their own changes. Changes made with the
//! tool are written back; only values that differ from what is stored are
//! written, so a save never rewrites settings that were not changed. Secret
//! settings (the Wi-Fi key) never go to the registry.

use std::io;

use rongta_settings::PrinterSettings;

/// Merge stored registry values (already validated and canonical, as
/// returned by `registry::list_settings`) over `settings`.
///
/// Returns one message per value that could not be applied.
pub fn merge_stored(settings: &mut PrinterSettings, stored: &[(String, String)]) -> Vec<String> {
    let mut problems = Vec::new();
    for (id, text) in stored {
        if rongta_settings::is_secret(id) {
            continue;
        }
        let result = rongta_settings::parse_value(id, text).and_then(|v| settings.set(id, v));
        if let Err(e) = result {
            problems.push(format!("ignored stored setting {id}: {e}"));
        }
    }
    problems
}

/// Values of `desired` that must be written so the store matches it:
/// every non-secret setting whose canonical text differs from `stored`.
pub fn pending_updates(
    stored: &[(String, String)],
    desired: &PrinterSettings,
) -> Vec<(&'static str, String)> {
    desired
        .port_values()
        .into_iter()
        .filter(|(id, _)| !rongta_settings::is_secret(id))
        .map(|(id, value)| (id, rongta_monreg::setting_text(&value)))
        .filter(|(id, text)| {
            stored
                .iter()
                .find(|(stored_id, _)| stored_id == id)
                .is_none_or(|(_, stored_text)| stored_text != text)
        })
        .collect()
}

/// What [`sync`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    /// The port monitor has no entry for this port (no queue installed);
    /// nothing was written.
    NoPort,
    /// The stored values already matched.
    UpToDate,
    /// This many values were written.
    Updated(usize),
}

/// Stored settings of `port`, or `None` when the monitor has no entry for
/// it.
#[cfg(windows)]
pub fn load(port: &str) -> Option<Vec<(String, String)>> {
    use rongta_monreg::registry;
    registry::has_port(port).then(|| registry::list_settings(port))
}

#[cfg(not(windows))]
pub fn load(_port: &str) -> Option<Vec<(String, String)>> {
    None
}

/// Write the settings of `port` that differ from the store.
///
/// Ports the monitor does not know are left alone (no key is created for
/// them). Every value is attempted; the error lists the ones that failed.
pub fn sync(port: &str, settings: &PrinterSettings) -> Result<SyncOutcome, String> {
    sync_with(port, load(port), settings, |id, text| save(port, id, text))
}

#[cfg(windows)]
fn save(port: &str, id: &str, text: &str) -> io::Result<()> {
    rongta_monreg::registry::try_save_setting(port, id, text)
}

#[cfg(not(windows))]
fn save(_port: &str, _id: &str, _text: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the port monitor store exists only on Windows",
    ))
}

/// [`sync`] with the stored values and the writer passed in.
fn sync_with(
    port: &str,
    stored: Option<Vec<(String, String)>>,
    settings: &PrinterSettings,
    mut save: impl FnMut(&str, &str) -> io::Result<()>,
) -> Result<SyncOutcome, String> {
    let Some(stored) = stored else {
        return Ok(SyncOutcome::NoPort);
    };
    let updates = pending_updates(&stored, settings);
    if updates.is_empty() {
        return Ok(SyncOutcome::UpToDate);
    }
    let mut failed = Vec::new();
    let mut denied = false;
    for (id, text) in &updates {
        if let Err(e) = save(id, text) {
            denied |= e.kind() == io::ErrorKind::PermissionDenied;
            failed.push(format!("{id}: {e}"));
        }
    }
    if failed.is_empty() {
        return Ok(SyncOutcome::Updated(updates.len()));
    }
    Err(format!(
        "cannot update the port monitor's settings for {port} ({} of {} values failed: {}); \
         your saved settings are used by this tool, but the printer's property page and \
         other users keep the stored values{}",
        failed.len(),
        updates.len(),
        failed.join("; "),
        if denied {
            "; run the tool as administrator to update them"
        } else {
            ""
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_settings::SettingValue;

    fn stored(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(id, v)| (id.to_string(), v.to_string()))
            .collect()
    }

    /// Some non-secret text setting and some numeric one, from the table.
    fn ids() -> (&'static str, &'static str) {
        let defs = rongta_settings::SETTING_DEFS;
        let number = defs
            .iter()
            .find(|d| {
                !d.is_secret()
                    && matches!(
                        PrinterSettings::default().get(d.id),
                        Some(SettingValue::Number(_))
                    )
            })
            .expect("a numeric setting")
            .id;
        let toggle = defs
            .iter()
            .find(|d| {
                !d.is_secret()
                    && matches!(
                        PrinterSettings::default().get(d.id),
                        Some(SettingValue::Bool(_))
                    )
            })
            .expect("a toggle setting")
            .id;
        (number, toggle)
    }

    #[test]
    fn stored_values_override_the_profile() {
        let (_, toggle) = ids();
        let mut settings = PrinterSettings::default();
        let flipped = !settings.get_bool(toggle);
        let problems = merge_stored(
            &mut settings,
            &stored(&[(toggle, if flipped { "1" } else { "0" })]),
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(settings.get_bool(toggle), flipped);
    }

    #[test]
    fn invalid_or_secret_stored_values_are_not_applied() {
        let (number, _) = ids();
        let mut settings = PrinterSettings::default();
        let before = settings.clone();
        let problems = merge_stored(
            &mut settings,
            &stored(&[
                (number, "not a number"),
                ("no_such_setting", "1"),
                ("wifi_key", "x"),
            ]),
        );
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert_eq!(settings, before);
    }

    #[test]
    fn only_changed_values_are_written() {
        let (number, toggle) = ids();
        let settings = PrinterSettings::default();
        // Store everything as it is: nothing to write.
        let all: Vec<(String, String)> = settings
            .port_values()
            .into_iter()
            .map(|(id, v)| (id.to_string(), rongta_monreg::setting_text(&v)))
            .collect();
        assert!(pending_updates(&all, &settings).is_empty());

        // Change one value: only that one is written.
        let mut changed = settings.clone();
        changed
            .set_bool(toggle, !settings.get_bool(toggle))
            .unwrap();
        let updates = pending_updates(&all, &changed);
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(updates[0].0, toggle);

        // Missing values are written.
        let partial: Vec<(String, String)> =
            all.iter().filter(|(id, _)| id != number).cloned().collect();
        let updates = pending_updates(&partial, &settings);
        assert_eq!(updates.len(), 1, "{updates:?}");
        assert_eq!(updates[0].0, number);
    }

    #[test]
    fn secrets_are_never_written() {
        let mut settings = PrinterSettings::default();
        if rongta_settings::def("wifi_key").is_some() {
            settings.set_text("wifi_key", "hunter22").unwrap();
        }
        assert!(pending_updates(&[], &settings)
            .iter()
            .all(|(id, _)| !rongta_settings::is_secret(id)));
    }

    #[test]
    fn sync_writes_changes_and_reports_failures() {
        let (number, toggle) = ids();
        let mut settings = PrinterSettings::default();
        assert_eq!(
            sync_with("P", None, &settings, |_, _| panic!("no port: no write")),
            Ok(SyncOutcome::NoPort)
        );
        let all: Vec<(String, String)> = settings
            .port_values()
            .into_iter()
            .map(|(id, v)| (id.to_string(), rongta_monreg::setting_text(&v)))
            .collect();
        assert_eq!(
            sync_with("P", Some(all.clone()), &settings, |_, _| panic!(
                "up to date"
            )),
            Ok(SyncOutcome::UpToDate)
        );

        settings
            .set_bool(toggle, !settings.get_bool(toggle))
            .unwrap();
        let mut written = Vec::new();
        let outcome = sync_with("P", Some(all.clone()), &settings, |id, text| {
            written.push((id.to_string(), text.to_string()));
            Ok(())
        });
        assert_eq!(outcome, Ok(SyncOutcome::Updated(1)));
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, toggle);

        let partial: Vec<(String, String)> =
            all.into_iter().filter(|(id, _)| id != number).collect();
        let err = sync_with("P", Some(partial), &settings, |id, _| {
            if id == number {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        })
        .unwrap_err();
        assert!(err.contains("1 of 2 values failed"), "{err}");
        assert!(err.contains(number), "{err}");
        assert!(err.contains("administrator"), "{err}");
    }

    #[cfg(not(windows))]
    #[test]
    fn host_has_no_port_store() {
        assert_eq!(load("RongtaUSB PORT:SN-1"), None);
        assert_eq!(
            sync("RongtaUSB PORT:SN-1", &PrinterSettings::default()),
            Ok(SyncOutcome::NoPort)
        );
    }
}
