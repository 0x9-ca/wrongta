//! INI persistence for [`PrinterSettings`].
//!
//! ```text
//! [base]
//! density=8
//! print_width_mode=80
//!
//! [communication]
//! wifi_ssid=receipts
//! ```
//!
//! Files written by this version start with [`FORMAT_MARKER`]. Files without
//! it were written by earlier versions (or by hand) and use their text
//! syntax: values are taken literally after trimming (quotes included) and
//! only `\\`, `\n` and `\r` are escapes. [`decode_lenient`] loads such
//! files value by value, so one value that no longer validates (a tab, a
//! text over the byte limit) does not discard the whole profile.

use crate::{
    def, in_queue, parse_value, Kind, PrinterSettings, Section, SettingValue, RETIRED_KEYS,
    SETTING_DEFS,
};

/// Serialize all settings, grouped by section.
///
/// Text values are escaped (`\\`, `\n`, `\r`, `\t`, `\"`) and written in
/// double quotes when they have leading or trailing whitespace or start with
/// a quote, so every value survives [`decode`] unchanged.
pub fn encode(settings: &PrinterSettings) -> String {
    encode_filtered(settings, true)
}

/// Like [`encode`] but leaves out secret settings (Wi-Fi key, ...).
pub fn encode_without_secrets(settings: &PrinterSettings) -> String {
    encode_filtered(settings, false)
}

/// Comment line that marks the text syntax of this version (see the module
/// documentation).
pub const FORMAT_MARKER: &str = "; rongta-settings format 2";

fn encode_filtered(settings: &PrinterSettings, include_secrets: bool) -> String {
    let mut out = format!("{FORMAT_MARKER}\n\n");
    for section in Section::ALL {
        let defs: Vec<_> = SETTING_DEFS
            .iter()
            .filter(|d| d.section == section && !d.in_queue())
            .filter(|d| include_secrets || !d.is_secret())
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
                SettingValue::Signed(n) => n.to_string(),
                SettingValue::Text(s) => encode_text(s),
            };
            out.push_str(&format!("{}={}\n", def.id, encoded));
        }
        out.push('\n');
    }
    out
}

fn encode_text(value: &str) -> String {
    let needs_quotes = value.starts_with(char::is_whitespace)
        || value.ends_with(char::is_whitespace)
        || value.starts_with('"');
    let mut out = String::with_capacity(value.len() + 2);
    if needs_quotes {
        out.push('"');
    }
    for c in value.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '"' if needs_quotes => out.push_str("\\\""),
            c => out.push(c),
        }
    }
    if needs_quotes {
        out.push('"');
    }
    out
}

/// Decode a text value: either `"quoted"` (taken verbatim between the
/// quotes) or bare (already trimmed by the caller). Both forms understand
/// the escapes written by [`encode_text`]; any other escape is an error.
fn decode_text(value: &str) -> Result<String, String> {
    let (body, quoted) = match value.strip_prefix('"') {
        Some(rest) => (rest, true),
        None => (value, false),
    };
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => return Err(format!("invalid escape \\{other}")),
                None => return Err("value ends with a lone backslash".into()),
            },
            '"' if quoted => {
                return if chars.as_str().is_empty() {
                    Ok(out)
                } else {
                    Err("text after the closing quote".into())
                };
            }
            c => out.push(c),
        }
    }
    if quoted {
        Err("missing closing quote".into())
    } else {
        Ok(out)
    }
}

/// Text syntax decoder used by earlier versions: the trimmed value taken
/// literally, with `\\`, `\n` and `\r` unescaped and any other backslash
/// kept.
fn decode_legacy_text(value: &str) -> String {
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

/// True when `text` carries [`FORMAT_MARKER`].
fn has_format_marker(text: &str) -> bool {
    text.lines().any(|line| line.trim() == FORMAT_MARKER)
}

/// Parse an INI file. Unknown sections, unknown keys and invalid values are
/// rejected so a typo never silently configures something else; missing
/// keys keep their default. Values follow the same rules as
/// [`crate::parse_value`]. Files without [`FORMAT_MARKER`] use the text
/// syntax of earlier versions.
pub fn decode(text: &str) -> Result<PrinterSettings, String> {
    decode_with_notes(text).map(|(settings, _)| settings)
}

/// Parse the file strictly and report each queue or retired key that was skipped.
pub(super) fn decode_with_notes(text: &str) -> Result<(PrinterSettings, Vec<String>), String> {
    let mut notes = Vec::new();
    let mut settings = PrinterSettings::default();
    let mut first = None;
    walk(
        text,
        &mut settings,
        &mut |e| {
            first = Some(e);
            false
        },
        &mut |note| notes.push(note),
    );
    match first {
        Some(e) => Err(e),
        None => Ok((settings, notes)),
    }
}

/// Like [`decode`], but a line that cannot be used is skipped instead of
/// failing the whole file: the setting keeps its default and the returned
/// list says why. Meant for loading saved profiles, which may come from an
/// earlier version with looser rules.
pub fn decode_lenient(text: &str) -> (PrinterSettings, Vec<String>) {
    let mut settings = PrinterSettings::default();
    let mut problems = Vec::new();
    let mut moved = Vec::new();
    walk(
        text,
        &mut settings,
        &mut |e| {
            problems.push(e);
            true
        },
        &mut |note| moved.push(note),
    );
    let mut warnings = moved;
    warnings.extend(problems);
    (settings, warnings)
}

/// Decode `text` into `settings`, reporting each problem to `problem`, which
/// returns whether to go on, and each skipped queue or retired key to
/// `moved`.
///
/// Queue settings ([`crate::SettingDef::in_queue`]) and the retired
/// `feed_lines` and `line_spacing` are skipped without validating their
/// values because only the Windows queue stores them. A profile therefore
/// never changes them.
fn walk(
    text: &str,
    settings: &mut PrinterSettings,
    problem: &mut dyn FnMut(String) -> bool,
    moved: &mut dyn FnMut(String),
) {
    let current_syntax = has_format_marker(text);
    let mut section: Option<Section> = None;
    for (line_no, raw) in text.lines().enumerate() {
        let line_no = line_no + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            match Section::from_key(name.trim()) {
                Some(s) => section = Some(s),
                None => {
                    // Lenient: keys below are still matched by their id.
                    section = None;
                    if !problem(format!("line {line_no}: unknown section [{name}]")) {
                        return;
                    }
                }
            }
            continue;
        }
        if let Some((key, _)) = line.split_once('=') {
            let key = key.trim();
            if in_queue(key) {
                moved(format!(
                    "line {line_no}: {key} was skipped because the Windows print queue now \
                     keeps this setting"
                ));
                continue;
            }
            if RETIRED_KEYS.contains(&key) {
                moved(format!(
                    "line {line_no}: {key} was skipped because the Windows print queue now \
                     keeps the feed after print"
                ));
                continue;
            }
        }
        if let Err(e) = decode_line(line, line_no, section, current_syntax, settings) {
            if !problem(e) {
                return;
            }
        }
    }
}

/// Decode one `key=value` line into `settings`.
fn decode_line(
    line: &str,
    line_no: usize,
    section: Option<Section>,
    current_syntax: bool,
    settings: &mut PrinterSettings,
) -> Result<(), String> {
    let (key, value) = line
        .split_once('=')
        .ok_or_else(|| format!("line {line_no}: expected key=value"))?;
    let key = key.trim();
    let value = value.trim();
    let def = def(key).ok_or_else(|| format!("line {line_no}: unknown setting {key}"))?;
    if let Some(section) = section {
        if def.section != section {
            return Err(format!(
                "line {line_no}: {key} belongs in [{}], not [{}]",
                def.section.key(),
                section.key()
            ));
        }
    }
    let text_value;
    let value = if matches!(def.kind, Kind::Text { .. }) {
        text_value = if current_syntax {
            decode_text(value).map_err(|e| format!("line {line_no}: {key}: {e}"))?
        } else {
            decode_legacy_text(value)
        };
        text_value.as_str()
    } else {
        value
    };
    let parsed = parse_value(key, value).map_err(|e| format!("line {line_no}: {e}"))?;
    settings
        .set(key, parsed)
        .map_err(|e| format!("line {line_no}: {e}"))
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
    fn text_whitespace_and_quotes_round_trip() {
        for value in [
            " pass ",
            "\u{3000}key",
            "trail\u{a0}",
            "\"quoted\"",
            "a\"b",
            "back\\slash ",
            " ",
        ] {
            let mut settings = PrinterSettings::default();
            settings.set_text("wifi_ssid", value).unwrap();
            let text = settings.to_ini();
            let back = decode(&text).unwrap_or_else(|e| panic!("{value:?}: {e}\n{text}"));
            assert_eq!(back.get_str("wifi_ssid"), value, "{text}");
        }
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_key", " pass ").unwrap();
        assert_eq!(
            decode(&settings.to_ini()).unwrap().get_str("wifi_key"),
            " pass "
        );
    }

    #[test]
    fn rejects_bad_text_syntax() {
        let current = |body: &str| decode(&format!("{FORMAT_MARKER}\n[communication]\n{body}\n"));
        assert!(current("wifi_ssid=\"open").is_err());
        assert!(current("wifi_ssid=\"a\"b").is_err());
        assert!(current("wifi_ssid=a\\qb").is_err());
        assert!(current("wifi_ssid=a\\").is_err());
        // escaped control characters are still rejected by validation, in
        // both syntaxes
        assert!(current("wifi_ssid=a\\nb").is_err());
        assert!(decode("[communication]\nwifi_ssid=a\\nb\n").is_err());
        assert!(current("network_ip=abc").is_err());
    }

    #[test]
    fn rejects_unknown_toggle_words() {
        assert!(decode("[control]\nauto_reprint=enable\n").is_err());
        assert!(decode("[control]\nauto_reprint=onn\n").is_err());
        let s = decode("[control]\nauto_reprint=On\n").unwrap();
        assert!(s.get_bool("auto_reprint"));
        let s = decode("[control]\nauto_reprint=yes\n").unwrap();
        assert!(s.get_bool("auto_reprint"));
    }

    #[test]
    fn encoded_files_carry_the_format_marker() {
        let text = PrinterSettings::default().to_ini();
        assert!(text.starts_with(FORMAT_MARKER), "{text}");
        assert!(has_format_marker(&text));
    }

    #[test]
    fn files_of_earlier_versions_keep_their_text_syntax() {
        // Earlier versions wrote text raw: quotes and unknown escapes are
        // part of the value.
        let s = decode("[communication]\nwifi_ssid=\"quoted\"\n").unwrap();
        assert_eq!(s.get_str("wifi_ssid"), "\"quoted\"");
        let s = decode("[communication]\nwifi_ssid=a\\qb\\\\c\n").unwrap();
        assert_eq!(s.get_str("wifi_ssid"), "a\\qb\\c");
        // The current syntax applies once the marker is present.
        let text = format!("{FORMAT_MARKER}\n[communication]\nwifi_ssid=\"quoted\"\n");
        assert_eq!(decode(&text).unwrap().get_str("wifi_ssid"), "quoted");
    }

    #[test]
    fn lenient_decode_skips_only_the_bad_values() {
        // An old profile: a raw tab and an SSID over the 32-byte limit (it
        // was counted in characters before), next to good values.
        let long = "caf\u{e9}-Wi-Fi-\u{7f51}\u{7edc}\u{540d}\u{79f0}\u{5f88}\u{957f}\u{7684}\u{540d}\u{5b57}";
        assert!(long.len() > 32 && long.chars().count() <= 32);
        let text = format!(
            "[base]\ndensity=3\n[communication]\nwifi_ssid={long}\nnetwork_ip=10.0.0.1\twork\n\
             [control]\nauto_reprint=on\n"
        );
        assert!(decode(&text).is_err());
        let (settings, warnings) = decode_lenient(&text);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(settings.get_u32("density"), 3);
        assert!(settings.get_bool("auto_reprint"));
        let defaults = PrinterSettings::default();
        assert_eq!(settings.get_str("wifi_ssid"), defaults.get_str("wifi_ssid"));
        assert_eq!(
            settings.get_str("network_ip"),
            defaults.get_str("network_ip")
        );
        // A clean file has no warnings.
        let (back, warnings) = decode_lenient(&settings.to_ini());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(back, settings);
    }

    #[test]
    fn strict_import_reports_skipped_keys_in_file_order() {
        let text = "[base]\ncode_page=16\ndensity=3\n[paper]\nfeed_lines=3\n";
        let (settings, notes) = PrinterSettings::from_ini_with_notes(text).unwrap();
        assert_eq!(settings.get_u32("density"), 3);
        assert_eq!(settings, decode(text).unwrap());
        assert_eq!(notes.len(), 2);
        assert!(notes[0].starts_with("line 2: code_page"));
        assert!(notes[1].starts_with("line 5: feed_lines"));
        for invalid in ["[unknown]", "[base]\nunknown=1", "density=3", "[base]\ndensity=99"] {
            assert!(PrinterSettings::from_ini_with_notes(&format!("{text}{invalid}")).is_err());
        }
    }

    #[test]
    fn queue_settings_and_old_feed_keys_are_skipped() {
        // A profile of an earlier version: queue settings and the retired
        // feed keys, next to settings the profile still keeps.
        let text = "[base]\ndensity=3\ncode_page=16\nchinese_mode=off\n\
                    [paper]\nfeed_lines=3\nfeed_mm=4\ncut_mode=0\n\
                    [print]\nline_spacing=30\ninverse=on\n\
                    [control]\npanel_buttons=off\ndrawer_kick=on\nauto_reprint=on\n";
        let defaults = PrinterSettings::default();
        // Strict decode accepts the file and leaves every queue setting at
        // its default, whatever the profile said.
        let strict = decode(text).unwrap();
        assert_eq!(strict.get_u32("density"), 3);
        assert!(strict.get_bool("auto_reprint"));
        for def in crate::queue_defs() {
            assert_eq!(strict.get(def.id), defaults.get(def.id), "{}", def.id);
        }
        // Lenient decode gives the same settings and says what was skipped.
        let (lenient, notes) = decode_lenient(text);
        assert_eq!(lenient, strict);
        assert_eq!(notes.len(), 9, "{notes:?}");
        assert!(notes.iter().any(|n| n.contains("code_page") && n.contains("Windows print queue now keeps this setting")));
        assert!(notes.iter().any(|n| n.contains("feed_lines") && n.contains("keeps the feed after print")));
        // Values a queue setting would reject do not matter: they are not
        // read. Values of the retired keys are not read either.
        assert!(decode("[base]\ncode_page=not-a-page\n").is_ok());
        assert!(decode("feed_lines=99\nline_spacing=x\n").is_ok());
        // A file in the wrong section is still skipped, not rejected.
        assert!(decode("[communication]\nfont=1\n").is_ok());
        // Neither kind is ever written again.
        let out = encode(&lenient);
        for key in ["code_page", "feed_mm", "cut_mode", "inverse", "panel_buttons", "drawer_kick"] {
            assert!(!out.contains(&format!("\n{key}=")), "{key}\n{out}");
        }
        assert!(!out.contains("feed_lines") && !out.contains("line_spacing"));
        // Other problems are still reported, after the skipped keys.
        let (_, notes) = decode_lenient("font=2\ndensity=99\n");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[1].contains("density"), "{notes:?}");
    }
    #[test]
    fn missing_values_keep_defaults() {
        let settings = decode("[base]\ndensity=3\n").unwrap();
        assert_eq!(settings.get_u32("density"), 3);
        assert_eq!(settings.get_u32("speed"), 0);
    }
}
