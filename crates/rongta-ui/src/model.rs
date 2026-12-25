//! Setting list shown by the property page.

use std::collections::BTreeMap;

use rongta_settings::{parse_value, Apply, Kind, SettingDef, SettingValue, SETTING_DEFS};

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

/// The text for the edit field: the name of a choice or `On`/`Off`, else the
/// stored text. Setting the shown text again never changes the value.
pub fn edit_text(def: &SettingDef, raw: &str) -> String {
    let shown = match def.kind {
        Kind::Toggle | Kind::Enum(_) => display_value(def, raw),
        _ => return raw.to_string(),
    };
    match (parse_value(def.id, &shown), parse_value(def.id, raw)) {
        (Ok(a), Ok(b)) if a == b => shown,
        _ => raw.to_string(),
    }
}

/// True when the page may change the setting. Secret settings are never
/// stored from here. Those without a known command for the RP332 are
/// disabled, as in the app.
pub fn is_editable(def: &SettingDef) -> bool {
    !def.is_secret() && def.apply != Apply::Unsupported
}

/// What can be entered for a setting, or `None` for free text.
pub fn accepted_values(def: &SettingDef) -> Option<String> {
    match def.kind {
        Kind::Toggle => Some("Choices: On, Off.".into()),
        Kind::Enum(choices) => {
            let labels: Vec<_> = choices.iter().map(|c| c.label).collect();
            Some(format!("Choices: {}.", labels.join(", ")))
        }
        Kind::Number { min, max, unit: "", .. } => Some(format!("Range: {min} to {max}.")),
        Kind::Number { min, max, unit, .. } => Some(format!("Range: {min} to {max} {unit}.")),
        Kind::Signed { min, max, unit, .. } => Some(format!("Range: {min} to {max} {unit}.")),
        _ => None,
    }
}

/// What changing the setting here does to the printer, when that is less than
/// one would expect.
fn effect_note(def: &SettingDef) -> Option<&'static str> {
    if def.is_secret() {
        return Some(
            "This page never stores this value. Use \"Open full tool\" to keep it in your own settings profile; this version cannot send it to the printer.",
        );
    }
    match def.apply {
        // The app uses it for its Print stored logo button, as the help says.
        Apply::Stored if def.id == "logo_slot" => None,
        Apply::Stored if def.id == "auto_cut" => Some(
            "Saved only, not sent to the printer. The Paper Cut setting of the Windows queue decides whether a document is cut.",
        ),
        Apply::Stored => Some("Saved only, not sent to the printer."),
        Apply::Config => {
            Some("Sent only with the Apply button of its group in the Wrongta Printer Tool.")
        }
        // Most help texts of these settings say it themselves.
        Apply::Unsupported if def.help.contains("RP332") || def.help.contains("never sent") => None,
        Apply::Unsupported => Some("Not supported on the RP332."),
        Apply::EscPos | Apply::Composite => None,
    }
}

/// The help text of the page for one setting.
pub fn help_text(def: &SettingDef) -> String {
    let accepted = is_editable(def).then(|| accepted_values(def)).flatten();
    [
        Some(def.help),
        accepted.as_deref(),
        effect_note(def),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ")
}

/// Check a typed value. The error names the setting as the page does and
/// what it accepts, once.
pub fn check_value(def: &SettingDef, text: &str) -> Result<SettingValue, String> {
    parse_value(def.id, text).map_err(|error| {
        // The error starts with the internal id of the setting.
        let error = error.replacen(def.id, def.label, 1);
        let complete = match def.kind {
            Kind::Toggle => error.contains("on/off"),
            Kind::Enum(choices) => choices.iter().all(|c| error.contains(c.label)),
            Kind::Number { max, .. } => error.contains(&max.to_string()),
            Kind::Signed { max, .. } => error.contains(&max.to_string()),
            _ => true,
        };
        match accepted_values(def).filter(|_| !complete) {
            Some(accepted) => format!("{error}\n\n{accepted}"),
            None => error,
        }
    })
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

    fn page_defs() -> impl Iterator<Item = &'static SettingDef> {
        rows(&BTreeMap::new()).into_iter().map(|r| def(r.id).unwrap())
    }

    #[test]
    fn the_text_in_the_edit_field_is_accepted_unchanged() {
        for def in page_defs() {
            let raws: Vec<String> = match def.kind {
                Kind::Enum(choices) => choices.iter().map(|c| c.value.to_string()).collect(),
                Kind::Toggle => vec!["1".into(), "0".into()],
                _ => vec![def.default.to_string()],
            };
            for raw in raws {
                let shown = edit_text(def, &raw);
                assert_eq!(parse_value(def.id, &shown), parse_value(def.id, &raw), "{}", def.id);
                if let Kind::Enum(choices) = def.kind {
                    assert!(choices.iter().any(|c| c.label == shown), "{}: {shown}", def.id);
                }
            }
        }
        // A number has no unit in the edit field, and damaged text stays.
        assert_eq!(edit_text(def("black_mark_width").unwrap(), "5"), "5");
        assert_eq!(edit_text(def("serial_parity").unwrap(), "7"), "7");
    }

    #[test]
    fn the_help_says_what_can_be_entered_and_what_it_does() {
        let help = |id: &str| help_text(def(id).unwrap());
        assert_eq!(
            help("serial_parity"),
            "Serial parity. Choices: None, Odd, Even. Saved only, not sent to the printer."
        );
        assert!(help("network_dhcp").contains("Choices: On, Off. Sent only with the Apply button"));
        assert!(help("black_mark_width").contains("Range: 0 to 100 mm."));
        assert!(help("auto_cut").contains("The Paper Cut setting of the Windows queue decides"));
        assert!(!help("logo_slot").contains("Saved only"));
        assert!(help("wifi_key").contains("This page never stores this value."));
        for def in page_defs().filter(|d| d.apply == Apply::Unsupported && !d.is_secret()) {
            assert!(!is_editable(def));
            let help = help_text(def);
            assert!(help.contains("RP332") || help.contains("never sent"), "{help}");
            assert!(!help.contains("Choices:") && !help.contains("Range:"), "{help}");
        }
        assert_eq!(help("wifi_ssid"), "Network name. Not supported on the RP332.");
    }

    #[test]
    fn every_help_text_fits_its_control() {
        use crate::template::{HELP_HEIGHT, HELP_WIDTH};
        // An average character is 4 dialog units wide and a line 8 high. A
        // sixth of each line is left for the words that wrap.
        let line = HELP_WIDTH as usize / 4 * 5 / 6;
        let lines = HELP_HEIGHT as usize / 8;
        for def in page_defs() {
            let help = help_text(def);
            let len = help.chars().count();
            assert!(len <= line * lines, "{}: {len} characters, {help}", def.id);
        }
    }

    #[test]
    fn a_refused_value_is_explained_with_the_name_on_the_page() {
        for (id, text, label, accepted) in [
            ("serial_parity", "7", "Parity", &["None", "Odd", "Even"][..]),
            ("serial_parity", "x", "Parity", &["None", "Odd", "Even"]),
            ("black_mark_width", "x", "", &["100"]),
            ("black_mark_width", "101", "", &["100"]),
            ("network_dhcp", "x", "", &["on/off"]),
        ] {
            let error = check_value(def(id).unwrap(), text).unwrap_err();
            assert!(error.starts_with(label) && !error.contains(id), "{error}");
            for value in accepted {
                assert_eq!(error.matches(value).count(), 1, "{value}: {error}");
            }
        }
        let value = check_value(def("serial_parity").unwrap(), "even");
        assert_eq!(value, Ok(SettingValue::Number(2)));
    }

    #[test]
    fn unknown_enum_value_is_shown_raw() {
        let def = def("speed").unwrap();
        assert_eq!(display_value(def, "99"), "99");
        assert_eq!(display_value(def, "1"), "Medium");
    }
}
