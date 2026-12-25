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
//! only `\\`, `\n` and `\r` are escapes. [`load`] reads such
//! files value by value, so one value that no longer validates (a tab, a
//! text over the byte limit) does not discard the whole profile.
//!
//! Section names and keys may be written in any case. Comments start with `;`
//! or `#` and need a line of their own or follow a section header. After a
//! value they would be part of it, because both characters are valid in a
//! network name.

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::path::Path;

use crate::{
    parse_value, shown, Kind, PrinterSettings, Section, SettingDef, SettingValue, RETIRED_KEYS,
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
///
/// Version 0.4.0 reads every other marker as the oldest syntax and says
/// nothing. Do not raise the number for a change that 0.4.0 would misread;
/// add a new key instead, which it reports.
pub const FORMAT_MARKER: &str = "; rongta-settings format 2";

/// The number in [`FORMAT_MARKER`].
const FORMAT: u32 = 2;

/// Largest settings file [`read_file`] accepts. A complete one is under 3 KB.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Most messages of one kind [`load`] returns for a file.
const MAX_MESSAGES: usize = 100;

/// Problem of a file without any known key.
pub const NO_SETTINGS: &str = "the file contains no settings";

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
                Some(other) => {
                    return Err(format!("invalid escape \\{}", shown(&other.to_string())))
                }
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

/// The number of the first `; rongta-settings format N` comment, written in
/// any case and spacing.
fn format_number(text: &str) -> Option<u32> {
    text.lines().find_map(|line| {
        let mut words = line.trim().strip_prefix(';')?.split_whitespace();
        let mut is = |word: &str| words.next().is_some_and(|w| w.eq_ignore_ascii_case(word));
        if is("rongta-settings") && is("format") {
            words.next()?.parse().ok()
        } else {
            None
        }
    })
}

/// Read a settings file as text, refusing one that is far too large or not
/// UTF-8 before anything parses it. A missing file keeps its
/// [`io::ErrorKind::NotFound`].
pub fn read_file(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let invalid = |reason: &str| io::Error::new(io::ErrorKind::InvalidData, reason);
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid("the file is too large to be a settings file"));
    }
    String::from_utf8(bytes).map_err(|_| invalid("the file is not UTF-8 text; save it as UTF-8"))
}

/// Parse an INI file. Unknown sections, unknown keys, invalid values, keys
/// that are set twice and files without any setting are rejected so a typo
/// never silently configures something else; missing keys keep their default.
/// Values follow the same rules as [`crate::parse_value`]. Files without
/// [`FORMAT_MARKER`] use the text syntax of earlier versions.
pub fn decode(text: &str) -> Result<PrinterSettings, String> {
    decode_with_notes(text).map(|(settings, _)| settings)
}

/// Parse the file strictly and report each queue or retired key that was skipped.
pub(super) fn decode_with_notes(text: &str) -> Result<(PrinterSettings, Vec<String>), String> {
    let loaded = load(text);
    match loaded.problems.into_iter().next() {
        Some(problem) => Err(problem),
        None => Ok((loaded.settings, loaded.notes)),
    }
}

/// Like [`decode`], but a line that cannot be used is skipped instead of
/// failing the whole file: the setting keeps its default and the returned
/// list says why. The list starts with the notes about keys that were skipped
/// on purpose; [`load`] keeps those apart.
///
/// Callers take each message for a value that was not loaded, so a file
/// without settings, for example an empty one, gives no message here.
pub fn decode_lenient(text: &str) -> (PrinterSettings, Vec<String>) {
    let loaded = load(text);
    let mut warnings = loaded.notes;
    warnings.extend(loaded.problems.into_iter().filter(|p| p != NO_SETTINGS));
    (loaded.settings, warnings)
}

/// What [`load`] found in a settings file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    /// The values that could be used, defaults for the rest.
    pub settings: PrinterSettings,
    /// The settings whose value came from the file.
    pub present: Vec<&'static str>,
    /// What is wrong with the file, in the order it was found. Saving the
    /// settings over the file would lose what these lines hold.
    pub problems: Vec<String>,
    /// Keys that were skipped on purpose because the Windows queue keeps
    /// these settings now. Every profile of 0.3.0 and earlier has some;
    /// nothing is wrong with the file.
    pub notes: Vec<String>,
}

impl Loaded {
    /// `current` with the values of the file. A file can hold only some
    /// settings, for example an export without the Wi-Fi key. The others keep
    /// the value they have.
    pub fn merged_into(&self, current: &PrinterSettings) -> PrinterSettings {
        let mut merged = current.clone();
        for id in &self.present {
            if let Some(value) = self.settings.get(id) {
                // It was valid in the file, so it is valid here.
                let _ = merged.set(id, value.clone());
            }
        }
        merged
    }
}

/// Messages about one file, with a limit: a wrong file can have a million bad
/// lines.
#[derive(Default)]
struct Messages {
    list: Vec<String>,
    dropped: usize,
}

impl Messages {
    fn push(&mut self, message: String) {
        if self.list.len() < MAX_MESSAGES {
            self.list.push(message);
        } else {
            self.dropped += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.dropped > 0 {
            self.list.push(format!("and {} more", self.dropped));
        }
        self.list
    }
}

/// Read a saved profile value by value: a line that cannot be used is skipped
/// with a problem and its setting keeps the default. Meant for profiles that
/// may come from an earlier version with looser rules.
///
/// Queue settings ([`crate::SettingDef::in_queue`]) and the retired
/// `feed_lines` and `line_spacing` are skipped without validating their
/// values because only the Windows queue stores them. A profile therefore
/// never changes them.
///
/// When a key is set twice, the later valid value is used and the line it
/// replaces is reported.
pub fn load(text: &str) -> Loaded {
    // Windows PowerShell and Notepad can put a byte order mark in front.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut settings = PrinterSettings::default();
    let mut problems = Messages::default();
    let mut notes = Messages::default();
    let format = format_number(text);
    if let Some(newer) = format.filter(|n| *n > FORMAT) {
        problems.push(format!(
            "the file has settings format {newer} of a newer Wrongta version; this version reads \
             format {FORMAT}, and saving here would drop what it does not know"
        ));
    }
    let current_syntax = format.is_some_and(|n| n >= FORMAT);
    let mut section: Option<Section> = None;
    let mut set_on: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut has_settings = false;
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            // After a header that cannot be used, the keys below are still
            // matched by their id.
            section = match section_name(header) {
                Some(name) => {
                    let known = Section::from_key(name);
                    if known.is_none() {
                        problems.push(format!("line {line_no}: unknown section [{}]", shown(name)));
                    }
                    known
                }
                None => {
                    problems.push(format!("line {line_no}: expected [section]"));
                    None
                }
            };
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            problems.push(format!("line {line_no}: expected key=value"));
            continue;
        };
        let key = key.trim();
        // Not repeated in the message: in a line like `wifi_key secret=x` the
        // text before the sign holds the key itself.
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            problems.push(format!(
                "line {line_no}: the text before '=' is not a setting name"
            ));
            continue;
        }
        if let Some(retired) = RETIRED_KEYS.iter().find(|k| k.eq_ignore_ascii_case(key)) {
            has_settings = true;
            notes.push(format!(
                "line {line_no}: {retired} was skipped because the Windows print queue now \
                 keeps the feed after print"
            ));
            continue;
        }
        let Some(def) = SETTING_DEFS.iter().find(|d| d.id.eq_ignore_ascii_case(key)) else {
            problems.push(format!("line {line_no}: unknown setting {}", shown(key)));
            continue;
        };
        has_settings = true;
        if def.in_queue() {
            notes.push(format!(
                "line {line_no}: {} was skipped because the Windows print queue now \
                 keeps this setting",
                def.id
            ));
            continue;
        }
        match decode_value(def, value.trim(), section, current_syntax, &mut settings) {
            Ok(()) => {
                if let Some(first) = set_on.insert(def.id, line_no) {
                    problems.push(format!(
                        "line {first}: {} is set again on line {line_no}",
                        def.id
                    ));
                }
            }
            Err(e) => problems.push(format!("line {line_no}: {e}")),
        }
    }
    if !has_settings {
        problems.push(NO_SETTINGS.to_string());
    }
    Loaded {
        settings,
        present: set_on.into_keys().collect(),
        problems: problems.finish(),
        notes: notes.finish(),
    }
}

/// The name in a section header, given the text after the `[`. A comment may
/// follow the header.
fn section_name(header: &str) -> Option<&str> {
    let (name, rest) = header.split_once(']')?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with([';', '#'])).then(|| name.trim())
}

/// Decode the value of one `key=value` line into `settings`.
fn decode_value(
    def: &SettingDef,
    value: &str,
    section: Option<Section>,
    current_syntax: bool,
    settings: &mut PrinterSettings,
) -> Result<(), String> {
    if let Some(section) = section.filter(|s| *s != def.section) {
        return Err(format!(
            "{} belongs in [{}], not [{}]",
            def.id,
            def.section.key(),
            section.key()
        ));
    }
    let parsed = if !matches!(def.kind, Kind::Text { .. }) {
        parse_value(def.id, value)?
    } else if current_syntax {
        let text = decode_text(value).map_err(|e| format!("{}: {e}", def.id))?;
        parse_value(def.id, &text)?
    } else {
        parse_value(def.id, &decode_legacy_text(value))?
    };
    settings.set(def.id, parsed)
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
    fn names_the_settings_that_the_file_has() {
        let loaded = load("[base]\ncode_page=16\ndensity=oops\npaper_width=58\n[paper]\n");
        // Neither the queue's setting nor the value that cannot be used.
        assert_eq!(loaded.present, ["paper_width"]);
        assert!(load("").present.is_empty());
        let all = load(&PrinterSettings::default().to_ini()).present;
        assert_eq!(all.len(), SETTING_DEFS.iter().filter(|d| !d.in_queue()).count());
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
        assert_eq!(format_number(&text), Some(FORMAT));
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

    #[test]
    fn a_byte_order_mark_is_ignored() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", " shop ").unwrap();
        let text = format!("\u{feff}{}", settings.to_ini());
        assert_eq!(decode(&text).unwrap(), settings);
        assert_eq!(decode_lenient(&text), (settings, Vec::new()));
        // Also in front of a file without the marker.
        assert_eq!(decode("\u{feff}density=3").unwrap().get_u32("density"), 3);
        assert_eq!(decode("\u{feff}[base]\ndensity=3").unwrap().get_u32("density"), 3);
    }

    #[test]
    fn the_format_marker_is_read_as_a_number() {
        let ssid = "[communication]\nwifi_ssid=\" shop \"\n";
        for marker in ["; Rongta-Settings  Format 2", ";rongta-settings format 2", "; rongta-settings format 2 (edited)"] {
            let settings = decode(&format!("{marker}\n{ssid}")).unwrap();
            assert_eq!(settings.get_str("wifi_ssid"), " shop ", "{marker}");
        }
        for old in ["; rongta-settings format 1", "; rongta-settings", "; my printer"] {
            let settings = decode(&format!("{old}\n{ssid}")).unwrap();
            assert_eq!(settings.get_str("wifi_ssid"), "\" shop \"", "{old}");
        }
        // A newer format is read as well as possible, but never in silence.
        let newer = format!("; rongta-settings format 3\n{ssid}");
        assert!(decode(&newer).unwrap_err().contains("newer Wrongta version"));
        let loaded = load(&newer);
        assert_eq!(loaded.settings.get_str("wifi_ssid"), " shop ");
        assert_eq!(loaded.problems.len(), 1, "{:?}", loaded.problems);
    }

    #[test]
    fn a_file_without_settings_is_refused() {
        let exported = PrinterSettings::default().to_ini();
        // With bare carriage returns the whole file is one comment.
        let carriage_returns = exported.replace('\n', "\r");
        for text in ["", "\n\n", "; note\n# note\n", "[base]\n", &carriage_returns] {
            assert_eq!(decode(text).unwrap_err(), "the file contains no settings", "{text:?}");
            let loaded = load(text);
            assert_eq!(loaded.settings, PrinterSettings::default());
            assert_eq!(loaded.problems, ["the file contains no settings"]);
            // An empty profile can be saved again without a warning.
            assert_eq!(decode_lenient(text), (PrinterSettings::default(), Vec::new()));
        }
        assert_eq!(
            decode(&exported.replace('\n', "\r\n")).unwrap(),
            PrinterSettings::default()
        );
        // Keys that are skipped on purpose count.
        assert!(decode("feed_lines=3").is_ok() && decode("font=1").is_ok());
    }

    #[test]
    fn a_key_that_is_set_twice_is_reported() {
        let text = "[communication]\nnetwork_ip=10.0.0.1\n[communication]\nNetwork_IP=10.0.0.2\n";
        assert_eq!(decode(text).unwrap_err(), "line 2: network_ip is set again on line 4");
        let loaded = load(text);
        assert_eq!(loaded.settings.get_str("network_ip"), "10.0.0.2");
        assert_eq!(loaded.problems.len(), 1);
        // One message when one of the two values is not used anyway.
        for (text, line) in [("density=3\ndensity=x\n", 2), ("density=x\ndensity=3\n", 1)] {
            let loaded = load(text);
            assert_eq!(loaded.settings.get_u32("density"), 3);
            assert_eq!(loaded.problems, [format!("line {line}: density expects a number from 0 to 15")]);
        }
    }

    #[test]
    fn section_headers_and_keys_in_any_case() {
        let settings = decode("[Base] ; front desk\nDensity=3\n[ PAPER ]\nPaper_Save_Top=ON\n").unwrap();
        assert_eq!(settings.get_u32("density"), 3);
        assert!(settings.get_bool("paper_save_top"));
        // A header that cannot be used does not leave the one before active.
        for (header, message) in [
            ("[paper", "line 3: expected [section]"),
            ("[paper] x", "line 3: expected [section]"),
            ("[papre]", "line 3: unknown section [papre]"),
        ] {
            let loaded = load(&format!("[base]\ndensity=3\n{header}\npaper_save_top=on\n"));
            assert_eq!(loaded.problems, [message]);
            assert!(loaded.settings.get_bool("paper_save_top"), "{header}");
        }
        // In a value these characters are not a comment.
        let settings = decode("wifi_ssid=shop ; till #1").unwrap();
        assert_eq!(settings.get_str("wifi_ssid"), "shop ; till #1");
    }

    #[test]
    fn messages_do_not_repeat_secrets_or_control_characters() {
        for line in ["wifi_key hunter22=x", "wifi_key: hunter22=x", "\u{1b}]0;hunter22\u{7}=1", "=hunter22"] {
            assert_eq!(
                decode(line).unwrap_err(),
                "line 1: the text before '=' is not a setting name"
            );
        }
        let long = "x".repeat(5000);
        for text in [
            "[\u{1b}[2J]".to_string(),
            "[base]\npaper_width=\u{1b}[2J".to_string(),
            format!("{FORMAT_MARKER}\nwifi_ssid=\\\u{1b}"),
            format!("[{long}]"),
            format!("{long}=1"),
            format!("paper_width={long}"),
        ] {
            let message = decode(&text).unwrap_err();
            assert!(!message.contains(char::is_control), "{message:?}");
            assert!(message.len() < 250, "{message:?}");
        }
    }

    #[test]
    fn the_number_of_messages_is_limited() {
        let loaded = load(&"font=1\nbad\n".repeat(5000));
        assert_eq!((loaded.notes.len(), loaded.problems.len()), (101, 101));
        assert_eq!(loaded.notes[100], "and 4900 more");
        assert_eq!(loaded.problems[100], "and 4900 more");
    }

    #[test]
    fn skipped_queue_settings_are_notes_and_not_problems() {
        let loaded = load("[base]\ncode_page=16\ndensity=99\n[paper]\nfeed_lines=3\n");
        assert_eq!(loaded.notes.len(), 2, "{:?}", loaded.notes);
        assert_eq!(loaded.problems.len(), 1, "{:?}", loaded.problems);
        assert!(loaded.problems[0].starts_with("line 3: density"));
        assert_eq!(load("[base]\ncode_page=16\ndensity=9\n").problems, Vec::<String>::new());
    }

    #[test]
    fn negative_numbers_round_trip() {
        let mut settings = PrinterSettings::default();
        settings.set("black_mark_cut_position", SettingValue::Signed(-5)).unwrap();
        let text = settings.to_ini();
        assert!(text.contains("\nblack_mark_cut_position=-5\n"), "{text}");
        // Values from 0 up are written as before.
        assert!(text.contains("\nblack_mark_print_position=10\n"), "{text}");
        assert_eq!(decode(&text).unwrap(), settings);
    }

    #[test]
    fn files_are_read_with_a_size_limit() {
        let dir = std::env::temp_dir().join(format!("rongta-settings-ini-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("profile.ini");
        let missing = read_file(&path).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let text = PrinterSettings::default().to_ini();
        assert!(text.len() < 3 * 1024);
        std::fs::write(&path, &text).unwrap();
        assert_eq!(read_file(&path).unwrap(), text);
        std::fs::write(&path, vec![b';'; MAX_FILE_BYTES as usize]).unwrap();
        assert!(read_file(&path).is_ok());
        std::fs::write(&path, vec![b';'; MAX_FILE_BYTES as usize + 1]).unwrap();
        assert!(read_file(&path).unwrap_err().to_string().contains("too large"));
        std::fs::write(&path, b"wifi_ssid=caf\xE9").unwrap();
        assert!(read_file(&path).unwrap_err().to_string().contains("not UTF-8"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn random_values_round_trip_and_damaged_files_never_panic() {
        // A fixed seed, so a failure repeats.
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut random = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        const PIECES: [&str; 16] = [
            "a", "Z", "0", " ", "\"", "\\", "n", "=", ";", "#", "[", "]", "\u{a0}", "\u{feff}",
            "\u{2028}", "\u{202e}",
        ];
        for _ in 0..3000 {
            let mut settings = PrinterSettings::default();
            let ssid: String = (0..random(9)).map(|_| PIECES[random(PIECES.len())]).collect();
            let key: String = (0..random(20)).map(|_| PIECES[random(12)]).collect();
            settings.set_text("wifi_ssid", ssid).unwrap();
            settings.set_text("wifi_key", key.clone()).unwrap();
            settings.set_u32("density", random(16) as u32).unwrap();
            let offset = random(201) as i32 - 100;
            settings.set("black_mark_print_position", SettingValue::Signed(offset)).unwrap();
            let text = settings.to_ini();
            assert_eq!(decode(&text).unwrap(), settings, "{text}");
            assert_eq!(decode(&text.replace('\n', "\r\n")).unwrap(), settings, "{text}");
            assert!(!settings.to_ini_without_secrets().contains("wifi_key"));

            // Cut the file or replace one character, at a random place.
            let mut damaged: Vec<char> = text.chars().collect();
            let at = random(damaged.len());
            if random(2) == 0 {
                damaged.truncate(at);
            } else {
                damaged[at] = PIECES[random(PIECES.len())].chars().next().unwrap();
            }
            let damaged: String = damaged.into_iter().collect();
            let loaded = load(&damaged);
            match decode(&damaged) {
                Ok(strict) => assert_eq!(strict, loaded.settings),
                Err(problem) => assert_eq!(problem, loaded.problems[0]),
            }
        }
    }
}
