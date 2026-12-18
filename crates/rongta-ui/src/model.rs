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
}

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
        Kind::Text { secret, .. } => {
            if secret && !raw.is_empty() {
                "********".into()
            } else {
                raw.to_string()
            }
        }
    }
}

/// Build the rows for every known setting, using stored values where
/// available and the definition's default otherwise.
pub fn rows(stored: &BTreeMap<String, String>) -> Vec<SettingRow> {
    SETTING_DEFS
        .iter()
        .map(|def| {
            let value = stored
                .get(def.id)
                .cloned()
                .unwrap_or_else(|| def.default.to_string());
            SettingRow {
                id: def.id,
                label: def.label,
                display: display_value(def, &value),
                value,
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
        assert_eq!(display_value(key, "secret"), "********");
        let ssid = def("wifi_ssid").unwrap();
        assert_eq!(display_value(ssid, "shop"), "shop");
    }

    #[test]
    fn unknown_enum_value_is_shown_raw() {
        let def = def("speed").unwrap();
        assert_eq!(display_value(def, "99"), "99");
        assert_eq!(display_value(def, "1"), "Medium");
    }
}
