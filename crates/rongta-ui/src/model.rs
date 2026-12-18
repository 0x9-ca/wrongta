//! Setting list shown by the property page.

use std::collections::BTreeMap;

use rongta_settings::{Kind, SettingDef, SETTING_DEFS};

/// One line in the property page list box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingRow {
    pub id: &'static str,
    pub label: &'static str,
    /// Raw value as stored in the registry.
    pub value: String,
    /// Human readable value.
    pub display: String,
    /// Secret setting (Wi-Fi key): never stored in the registry, never
    /// shown, so `value` is always empty.
    pub secret: bool,
}

/// Text shown for a secret setting. Secrets are never persisted in the
/// port registry (which every user can read), so there is nothing to show.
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
        Kind::Number { unit, .. } => {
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

/// Build the rows for every known setting, using stored values where
/// available and the definition's default otherwise.
///
/// Secret settings never take a value from `stored`: the row carries an
/// empty value and [`SECRET_DISPLAY`], whatever a (legacy) registry holds.
pub fn rows(stored: &BTreeMap<String, String>) -> Vec<SettingRow> {
    SETTING_DEFS
        .iter()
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
    fn every_setting_has_a_row() {
        let rows = rows(&BTreeMap::new());
        assert_eq!(rows.len(), SETTING_DEFS.len());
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
