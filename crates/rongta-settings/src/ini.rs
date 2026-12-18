//! INI persistence for [`PrinterSettings`].
//!
//! ```text
//! [base]
//! density=8
//! chinese_mode=on
//!
//! [communication]
//! wifi_ssid=receipts
//! ```

use crate::{def, PrinterSettings, Section, SettingValue, SETTING_DEFS};

/// Serialize all settings, grouped by section.
pub fn encode(settings: &PrinterSettings) -> String {
    let mut out = String::new();
    for section in Section::ALL {
        let defs: Vec<_> = SETTING_DEFS
            .iter()
            .filter(|d| d.section == section)
            .collect();
        if defs.is_empty() {
            continue;
        }
        out.push_str(&format!("[{}]\n", section.key()));
        for def in defs {
            let Some(value) = settings.get(def.id) else {
                continue;
            };
            let encoded = match value {
                SettingValue::Bool(b) => {
                    if *b {
                        "on".to_string()
                    } else {
                        "off".to_string()
                    }
                }
                SettingValue::Number(n) => n.to_string(),
                SettingValue::Text(s) => escape(s),
            };
            out.push_str(&format!("{}={}\n", def.id, encoded));
        }
        out.push('\n');
    }
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Parse an INI file. Unknown keys are rejected so a typo never silently
/// configures nothing; missing keys keep their default.
pub fn decode(text: &str) -> Result<PrinterSettings, String> {
    let mut settings = PrinterSettings::default();
    let mut section: Option<Section> = None;
    for (line_no, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = Some(
                Section::from_key(name.trim())
                    .ok_or_else(|| format!("line {}: unknown section [{name}]", line_no + 1))?,
            );
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("line {}: expected key=value", line_no + 1))?;
        let key = key.trim();
        let value = value.trim();
        let def = def(key).ok_or_else(|| format!("line {}: unknown setting {key}", line_no + 1))?;
        if let Some(section) = section {
            if def.section != section {
                return Err(format!(
                    "line {}: {key} belongs in [{}], not [{}]",
                    line_no + 1,
                    def.section.key(),
                    section.key()
                ));
            }
        }
        let parsed = match def.kind {
            crate::Kind::Toggle => SettingValue::Bool(matches!(
                value.to_ascii_lowercase().as_str(),
                "on" | "true" | "1" | "yes"
            )),
            crate::Kind::Text { .. } => SettingValue::Text(unescape(value)),
            crate::Kind::Enum(_) | crate::Kind::Number { .. } => SettingValue::Number(
                value
                    .parse()
                    .map_err(|_| format!("line {}: {key} expects a number", line_no + 1))?,
            ),
        };
        settings
            .set(key, parsed)
            .map_err(|e| format!("line {}: {e}", line_no + 1))?;
    }
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_and_escapes() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", "a b\\c").unwrap();
        let text = settings.to_ini();
        assert!(text.contains("[base]"));
        assert!(text.contains("wifi_ssid=a b\\\\c"));
        assert_eq!(decode(&text).unwrap(), settings);
    }

    #[test]
    fn rejects_unknown_keys_and_wrong_sections() {
        assert!(decode("[base]\nnot_a_setting=1\n").is_err());
        assert!(decode("[paper]\ndensity=1\n").is_err());
    }

    #[test]
    fn missing_values_keep_defaults() {
        let settings = decode("[base]\ndensity=3\n").unwrap();
        assert_eq!(settings.get_u32("density"), 3);
        assert_eq!(settings.get_u32("speed"), 0);
    }
}
