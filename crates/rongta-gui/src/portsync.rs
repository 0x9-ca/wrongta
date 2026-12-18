//! Sharing per-port settings with the Windows port registry key.
//!
//! `HKLM\...\Monitors\RongtaUSB Printer Monitor\Ports\<port>\Settings` is
//! the store the driver's property page (OEM UI) edits. The GUI keeps its own
//! INI copy per port, so:
//!
//! * when a printer is selected, the registry values that changed since this
//!   user last saved the port's settings are laid over the INI values
//!   ([`overlay`] with `rongta_app::registry_overrides`), so edits made on
//!   the property page are not lost, and a user who cannot write the
//!   registry keeps their own changes;
//! * when settings are saved or applied, only values that differ are written,
//!   and a value someone else changed since the GUI read it is not
//!   overwritten ([`plan_sync`]);
//! * secret settings are never read from or written to the registry.

use std::collections::BTreeMap;

use rongta_monreg::{canonical_setting, setting_text};
use rongta_settings::{is_secret, parse_value, PrinterSettings};

/// Setting id -> canonical registry text.
pub type RegistryValues = BTreeMap<String, String>;

/// Lay registry `values` over `settings`. Unknown ids, secrets and values
/// that do not validate are ignored. Returns the ids whose value changed.
pub fn overlay(settings: &mut PrinterSettings, values: &RegistryValues) -> Vec<String> {
    let mut changed = Vec::new();
    for (id, text) in values {
        if is_secret(id) {
            continue;
        }
        let Ok(value) = parse_value(id, text) else {
            continue;
        };
        if settings.get(id) == Some(&value) {
            continue;
        }
        if settings.set(id, value).is_ok() {
            changed.push(id.clone());
        }
    }
    changed
}

/// What [`plan_sync`] decided.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SyncPlan {
    /// Values to write (id, canonical text).
    pub writes: Vec<(&'static str, String)>,
    /// Ids changed in the registry by someone else since `snapshot` was
    /// taken, to a value different from ours. They are not overwritten.
    pub conflicts: Vec<&'static str>,
    /// Values that cannot be stored (should not happen for validated
    /// settings).
    pub invalid: Vec<String>,
}

/// Decide which values of `desired` to write, given the registry's
/// `current` values and the `snapshot` read when the settings were loaded
/// (`None` when they were never read, e.g. the port was created later).
pub fn plan_sync(
    desired: &PrinterSettings,
    current: &RegistryValues,
    snapshot: Option<&RegistryValues>,
) -> SyncPlan {
    let mut plan = SyncPlan::default();
    for (id, value) in desired.port_values() {
        // port_values() already excludes secrets; never rely on it alone.
        if is_secret(id) {
            continue;
        }
        let text = match canonical_setting(id, &setting_text(&value)) {
            Ok(text) => text,
            Err(e) => {
                plan.invalid.push(format!("{id}: {e}"));
                continue;
            }
        };
        let now = current.get(id);
        if now == Some(&text) {
            continue;
        }
        if let Some(snapshot) = snapshot {
            if now.is_some() && now != snapshot.get(id) {
                plan.conflicts.push(id);
                continue;
            }
        }
        plan.writes.push((id, text));
    }
    plan
}

/// The registry values the GUI should remember after carrying out `plan`:
/// `base` (the snapshot the plan was made against, or the registry as read
/// when there was none) with every value written successfully. Ids in
/// conflict and ids whose write failed keep their `base` value, so a value
/// changed on the property page still differs from the snapshot: it stays
/// protected from the next save and is laid over the user's settings on
/// the next load (`rongta_app::registry_overrides`). `failures` are the
/// messages [`write`] returned (`"<id>: <error>"`).
pub fn snapshot_after_sync(
    base: &RegistryValues,
    plan: &SyncPlan,
    failures: &[String],
) -> RegistryValues {
    let mut next = base.clone();
    for (id, text) in &plan.writes {
        let prefix = format!("{id}:");
        if !failures.iter().any(|f| f.starts_with(&prefix)) {
            next.insert((*id).to_string(), text.clone());
        }
    }
    next
}

/// True when the port monitor has a registry entry for `port`.
#[cfg(windows)]
pub fn port_exists(port: &str) -> bool {
    rongta_monreg::registry::has_port(port)
}

#[cfg(not(windows))]
pub fn port_exists(_port: &str) -> bool {
    false
}

/// Valid, non-secret settings stored for `port`.
#[cfg(windows)]
pub fn read(port: &str) -> RegistryValues {
    rongta_monreg::registry::list_settings(port)
        .into_iter()
        .collect()
}

#[cfg(not(windows))]
pub fn read(_port: &str) -> RegistryValues {
    RegistryValues::new()
}

/// Write the planned values; returns one message per failed value.
#[cfg(windows)]
pub fn write(port: &str, writes: &[(&'static str, String)]) -> Vec<String> {
    writes
        .iter()
        .filter_map(|(id, text)| {
            rongta_monreg::registry::try_save_setting(port, id, text)
                .err()
                .map(|e| format!("{id}: {e}"))
        })
        .collect()
}

#[cfg(not(windows))]
pub fn write(_port: &str, writes: &[(&'static str, String)]) -> Vec<String> {
    writes
        .iter()
        .map(|(id, _)| format!("{id}: the Windows port registry is not available"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_settings::SettingValue;

    fn values(pairs: &[(&str, &str)]) -> RegistryValues {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn registry_of(settings: &PrinterSettings) -> RegistryValues {
        settings
            .port_values()
            .into_iter()
            .map(|(id, v)| {
                (
                    id.to_string(),
                    canonical_setting(id, &setting_text(&v)).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn overlay_takes_registry_values_and_ignores_secrets() {
        let mut settings = PrinterSettings::default();
        let width = settings.get_u32("paper_width");
        let other = if width == 58 { "80" } else { "58" };
        let changed = overlay(
            &mut settings,
            &values(&[
                ("paper_width", other),
                ("wifi_key", "leaked-secret"),
                ("no_such_setting", "1"),
            ]),
        );
        assert_eq!(changed, vec!["paper_width".to_string()]);
        assert_eq!(settings.get_u32("paper_width").to_string(), other);
        assert_ne!(settings.get_str("wifi_key"), "leaked-secret");
    }

    #[test]
    fn overlay_ignores_invalid_values() {
        let mut settings = PrinterSettings::default();
        let before = settings.clone();
        let changed = overlay(&mut settings, &values(&[("paper_width", "banana")]));
        assert!(changed.is_empty());
        assert_eq!(settings, before);
    }

    #[test]
    fn sync_writes_only_differences_and_never_secrets() {
        let mut desired = PrinterSettings::default();
        desired
            .set("wifi_key", SettingValue::Text("hunter22".into()))
            .unwrap();
        let current = registry_of(&PrinterSettings::default());
        let plan = plan_sync(&desired, &current, Some(&current));
        assert_eq!(plan, SyncPlan::default());

        // Empty registry: everything except secrets is written.
        let plan = plan_sync(&desired, &RegistryValues::new(), None);
        assert!(!plan.writes.is_empty());
        assert!(plan.writes.iter().all(|(id, _)| !is_secret(id)));
        assert!(plan.writes.iter().all(|(_, text)| text != "hunter22"));
    }

    #[test]
    fn sync_does_not_overwrite_concurrent_property_page_edits() {
        let defaults = PrinterSettings::default();
        let snapshot = registry_of(&defaults);
        let width = defaults.get_u32("paper_width");
        let (theirs, ours) = if width == 58 { (80, 76) } else { (58, 76) };

        // Someone changed paper_width on the property page after we loaded.
        let mut current = snapshot.clone();
        current.insert("paper_width".into(), theirs.to_string());

        // We changed it too: conflict, not overwritten.
        let mut desired = defaults.clone();
        desired.set_u32("paper_width", ours).unwrap();
        let plan = plan_sync(&desired, &current, Some(&snapshot));
        assert_eq!(plan.conflicts, vec!["paper_width"]);
        assert!(plan.writes.is_empty());

        // We did not touch it, but our (stale) value differs from theirs:
        // still not overwritten.
        let plan = plan_sync(&defaults, &current, Some(&snapshot));
        assert_eq!(plan.conflicts, vec!["paper_width"]);
        assert!(plan.writes.is_empty());

        // Without a snapshot there is nothing to compare: ours wins.
        let plan = plan_sync(&desired, &current, None);
        assert_eq!(plan.writes, vec![("paper_width", ours.to_string())]);
    }

    #[test]
    fn sync_writes_our_change_when_the_registry_is_unchanged() {
        let defaults = PrinterSettings::default();
        let snapshot = registry_of(&defaults);
        let mut desired = defaults.clone();
        let width = defaults.get_u32("paper_width");
        let ours = if width == 58 { 80 } else { 58 };
        desired.set_u32("paper_width", ours).unwrap();
        let plan = plan_sync(&desired, &snapshot, Some(&snapshot));
        assert_eq!(plan.writes, vec![("paper_width", ours.to_string())]);
        assert!(plan.conflicts.is_empty());
    }

    /// A save that runs into a property-page edit keeps the edit, and the
    /// snapshot it leaves behind must still show it on the next load and
    /// protect it on the next save.
    #[test]
    fn conflicting_edit_is_shown_after_save_and_not_reverted_later() {
        let defaults = PrinterSettings::default();
        let loaded = registry_of(&defaults);
        let width = defaults.get_u32("paper_width");
        let theirs = if width == 58 { 80 } else { 58 };
        let cut = defaults.get_u32("cut_mode");
        let our_cut = if cut == 0 { 1 } else { 0 };

        // The administrator changes paper_width after the GUI loaded; the
        // user changes only the cut mode and saves.
        let mut registry = loaded.clone();
        registry.insert("paper_width".into(), theirs.to_string());
        let mut desired = defaults.clone();
        desired.set_u32("cut_mode", our_cut).unwrap();
        let plan = plan_sync(&desired, &registry, Some(&loaded));
        assert_eq!(plan.conflicts, vec!["paper_width"]);
        assert_eq!(plan.writes, vec![("cut_mode", our_cut.to_string())]);
        let failures: Vec<String> = Vec::new();
        for (id, text) in &plan.writes {
            registry.insert((*id).to_string(), text.clone());
        }
        let saved = snapshot_after_sync(&loaded, &plan, &failures);
        assert_eq!(saved.get("cut_mode"), Some(&our_cut.to_string()));

        // Load: the INI still has the old width; the property-page value
        // is laid over it.
        let overrides = rongta_app::registry_overrides(&registry, Some(&saved));
        assert_eq!(overrides.get("paper_width"), Some(&theirs.to_string()));
        assert!(!overrides.contains_key("cut_mode"));
        let mut reloaded = desired.clone();
        overlay(&mut reloaded, &overrides);
        assert_eq!(reloaded.get_u32("paper_width"), theirs);

        // Saving the stale settings again must not revert it either.
        let plan = plan_sync(&desired, &registry, Some(&saved));
        assert_eq!(plan.conflicts, vec!["paper_width"]);
        assert!(plan.writes.is_empty());
    }

    #[test]
    fn failed_writes_keep_their_snapshot_value() {
        let defaults = PrinterSettings::default();
        let loaded = registry_of(&defaults);
        let width = defaults.get_u32("paper_width");
        let ours = if width == 58 { 80 } else { 58 };
        let mut desired = defaults.clone();
        desired.set_u32("paper_width", ours).unwrap();
        let plan = plan_sync(&desired, &loaded, Some(&loaded));
        let failures = vec!["paper_width: access denied".to_string()];
        let saved = snapshot_after_sync(&loaded, &plan, &failures);
        assert_eq!(saved, loaded);
        // The registry was not changed, so the user's own value is kept.
        assert!(rongta_app::registry_overrides(&loaded, Some(&saved)).is_empty());
    }
}
