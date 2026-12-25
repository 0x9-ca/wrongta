//! Setting list shown by the property page.

use std::collections::BTreeMap;

use rongta_settings::{Kind, SettingDef, SETTING_DEFS};

/// One line in the property page list box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    pub id: &'static str,
    pub label: &'static str,
    /// This holds the raw profile value or its default for non-secret settings.
    pub value: String,
    /// Human readable value.
    pub display: String,
    /// The page hides secret values, so `value` is empty when this flag is set.
    pub secret: bool,
}

/// The page displays this placeholder because it never reads secret values.
pub const SECRET_DISPLAY: &str = "(not stored)";

/// Format a stored value for the UI.
pub fn display_value(def: &SettingDef, raw: &str) -> String {
    match def.kind {
        Kind::Toggle => {
            if matches!(raw, "1" | "on" | "true") {
                "On".into()
            } else {
                "Off".into()
            }
        }
        Kind::Enum(choices) => raw
            .parse::<u32>()
            .ok()
            .and_then(|value| choices.iter().find(|c| c.value == value))
            .map(|c| c.label.to_string())
            .unwrap_or_else(|| raw.to_string()),
        Kind::Number { unit, .. } | Kind::Signed { unit, .. } => {
            if unit.is_empty() {
                raw.to_string()
            } else {
                format!("{raw} {unit}")
            }
        }
        Kind::Text { secret: true, .. } => SECRET_DISPLAY.into(),
        Kind::Text { .. } => raw.to_string(),
    }
}

/// Build rows in definition order using profile values or their defaults.
/// Profiles cannot store Windows queue settings or one-shot actions.
///
/// Secret rows always carry an empty value and [`SECRET_DISPLAY`] so that
/// even a secret supplied in `stored` stays hidden.
pub fn rows(stored: &BTreeMap<String, String>) -> Vec<SettingRow> {
    SETTING_DEFS
        .iter()
        .filter(|def| !def.in_queue() && !rongta_settings::is_action(def.id))
        .map(|def| {
            let secret = def.is_secret();
            let value = if secret {
                String::new()
            } else {
                stored
                    .get(def.id)
                    .cloned()
                    .unwrap_or_else(|| def.default.to_string())
            };
            SettingRow {
                id: def.id,
                label: def.label,
                display: display_value(def, &value),
                value,
                secret,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_settings::def;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn rows_exclude_queue_settings_and_actions_in_definition_order() {
        let rows = rows(&BTreeMap::new());
        let mut ids = rows.iter().map(|row| row.id);
        for def in SETTING_DEFS {
            if def.in_queue() || rongta_settings::is_action(def.id) {
                continue;
            }
            assert_eq!(ids.next(), Some(def.id));
        }
        assert_eq!(ids.next(), None);
        assert!(rows.iter().all(|r| !r.id.is_empty() && !r.label.is_empty()));
    }

    #[test]
    fn stored_values_override_defaults() {
        let rows = rows(&map(&[("density", "12"), ("paper_width", "58")]));
        let density = rows.iter().find(|r| r.id == "density").unwrap();
        assert_eq!(density.value, "12");
        assert_eq!(density.display, "12");
        let paper = rows.iter().find(|r| r.id == "paper_width").unwrap();
        assert_eq!(paper.display, "58 mm (384 dots)");
    }

    #[test]
    fn toggles_and_secrets_are_readable() {
        let toggle = def("chinese_mode").unwrap();
        assert_eq!(display_value(toggle, "1"), "On");
        assert_eq!(display_value(toggle, "0"), "Off");
        let key = def("wifi_key").unwrap();
        assert_eq!(display_value(key, "secret"), SECRET_DISPLAY);
        assert_eq!(display_value(key, ""), SECRET_DISPLAY);
        let ssid = def("wifi_ssid").unwrap();
        assert_eq!(display_value(ssid, "shop"), "shop");
    }

    #[test]
    fn stored_secrets_are_never_exposed() {
        let rows = rows(&map(&[("wifi_key", "hunter22"), ("wifi_ssid", "shop")]));
        let key = rows.iter().find(|r| r.id == "wifi_key").unwrap();
        assert!(key.secret);
        assert_eq!(key.value, "");
        assert_eq!(key.display, SECRET_DISPLAY);
        let ssid = rows.iter().find(|r| r.id == "wifi_ssid").unwrap();
        assert!(!ssid.secret);
        assert_eq!(ssid.value, "shop");
        assert!(rows.iter().all(|r| !r.display.contains("hunter22")));
    }

    #[test]
    fn unknown_enum_value_is_shown_raw() {
        let def = def("speed").unwrap();
        assert_eq!(display_value(def, "99"), "99");
        assert_eq!(display_value(def, "1"), "Medium");
    }
}
