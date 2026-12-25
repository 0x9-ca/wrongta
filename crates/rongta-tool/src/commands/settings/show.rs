//! `settings list`, `get` and `describe`.

use rongta_settings::{
    parse_value, Apply, ConfigGroup, Kind, PrinterSettings, Section, SettingDef, SettingValue,
    TextFormat,
};

use super::Profile;
use crate::cli::group_name;
use crate::error::{Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, out};

const IN_QUEUE: &str = "(kept by the Windows queue, see queue-settings)";

pub(super) fn list(profile: &Profile) -> Outcome {
    let settings = &profile.device.app.settings;
    out!("profile: {}", profile.source());
    let mut list = Vec::new();
    for section in Section::ALL {
        out!("[{}]", section.key());
        for def in rongta_settings::defs_in(section) {
            out!("  {:<28} {}", def.id, shown(settings, def));
            list.push(value_json(settings, def, false));
        }
    }
    profile.document();
    output::document(object! { "settings" => list });
    Ok(())
}

/// A value as `list` shows it. The profile has no values for the settings
/// that the queue keeps.
fn shown(settings: &PrinterSettings, def: &SettingDef) -> String {
    if def.in_queue() {
        return IN_QUEUE.into();
    }
    let text = settings.display(def.id);
    let spaces = text.starts_with(char::is_whitespace) || text.ends_with(char::is_whitespace);
    if text.is_empty() || spaces {
        format!("{text:?}")
    } else {
        text
    }
}

fn value_json(settings: &PrinterSettings, def: &SettingDef, with_secrets: bool) -> Json {
    let value = settings
        .get(def.id)
        .filter(|_| !def.in_queue() && (with_secrets || !def.is_secret()));
    object! {
        "id" => def.id,
        "section" => def.section.key(),
        "label" => def.label,
        "value" => value.map(raw_json),
        "text" => value.map(|_| settings.display(def.id)),
        "is_set" => def.is_secret().then(|| !settings.get_str(def.id).is_empty()),
        "kept_by" => if def.in_queue() { "windows-queue" } else { "profile" },
    }
}

fn raw_json(value: &SettingValue) -> Json {
    match value {
        SettingValue::Number(n) => (*n).into(),
        SettingValue::Signed(n) => (*n).into(),
        SettingValue::Bool(b) => (*b).into(),
        SettingValue::Text(s) => s.into(),
    }
}

/// The definition of `id`, for a command that prints its value.
pub(super) fn readable(id: &str, with_secrets: bool) -> Outcome<&'static SettingDef> {
    let def = find(id)?;
    if def.in_queue() {
        return Err(format!(
            "{} is not in the profile: the Windows queue keeps it. `wrongta-tool queue-settings \
             <queue>` shows it",
            def.id
        )
        .into());
    }
    if def.is_secret() && !with_secrets {
        return Err(Failure::usage(format!(
            "{} is secret. Add --with-secrets to print it",
            def.id
        )));
    }
    Ok(def)
}

/// Print one value in the form that `set` takes.
pub(super) fn get(profile: &Profile, def: &SettingDef) -> Outcome {
    let settings = &profile.device.app.settings;
    if let Some(value) = settings.get(def.id) {
        out!("{value}");
    }
    profile.document();
    output::document(object! { "setting" => value_json(settings, def, true) });
    Ok(())
}

pub(super) fn find(id: &str) -> Outcome<&'static SettingDef> {
    rongta_settings::def(id).ok_or_else(|| {
        format!("unknown setting {id}. `wrongta-tool settings describe` lists the names").into()
    })
}

pub(super) fn describe(id: Option<&str>) -> Outcome {
    let defs: Vec<&SettingDef> = match id {
        Some(id) => vec![find(id)?],
        None => rongta_settings::SETTING_DEFS.iter().collect(),
    };
    let mut list = Vec::new();
    for (index, def) in defs.into_iter().enumerate() {
        if index > 0 {
            out!("");
        }
        out!(
            "{}  ({}, section [{}])",
            def.id,
            def.label,
            def.section.key()
        );
        out!("  {}", def.help);
        out!("  accepts: {}", accepts(def));
        // The default of a queue setting is the queue's, not this one.
        let default = (!def.in_queue()).then(|| default_text(def));
        if let Some(default) = &default {
            out!("  default: {default}");
        }
        out!("  use:     {}", purpose(def));
        list.push(object! {
            "id" => def.id,
            "section" => def.section.key(),
            "label" => def.label,
            "help" => def.help,
            "accepts" => accepts(def),
            "choices" => choices(def),
            "default" => default,
            "use" => purpose(def),
            "kept_by" => if def.in_queue() { "windows-queue" } else { "profile" },
        });
    }
    output::document(object! { "settings" => list });
    Ok(())
}

fn default_text(def: &SettingDef) -> String {
    match parse_value(def.id, def.default) {
        Ok(_) if !def.default.is_empty() => PrinterSettings::default().display(def.id),
        _ => "not set".into(),
    }
}

/// The values and labels of a setting with a fixed list, for JSON.
fn choices(def: &SettingDef) -> Option<Vec<Json>> {
    match def.kind {
        Kind::Enum(choices) => Some(
            choices
                .iter()
                .map(|c| object! { "value" => c.value, "label" => c.label })
                .collect(),
        ),
        _ => None,
    }
}

/// The values that `set` accepts, in words.
fn accepts(def: &SettingDef) -> String {
    fn range(min: impl ToString, max: impl ToString, step: u32, unit: &str) -> String {
        let mut text = format!(
            "a whole number from {} to {}",
            min.to_string(),
            max.to_string()
        );
        if !unit.is_empty() {
            text.push_str(&format!(" (in {unit})"));
        }
        if step > 1 {
            text.push_str(&format!(", in steps of {step}"));
        }
        text
    }
    match def.kind {
        Kind::Toggle => "on or off".into(),
        Kind::Enum(choices) => {
            let list: Vec<String> = choices
                .iter()
                .map(|c| format!("{} ({})", c.value, c.label))
                .collect();
            format!("one of these numbers or names: {}", list.join(", "))
        }
        Kind::Number {
            min,
            max,
            step,
            unit,
        } => range(min, max, step, unit),
        Kind::Signed {
            min,
            max,
            step,
            unit,
        } => range(min, max, step, unit),
        Kind::Text {
            max_len, format, ..
        } => match format {
            TextFormat::Free => format!("text of at most {max_len} bytes"),
            TextFormat::PrintableAscii => {
                format!("text of at most {max_len} letters, digits and signs (ASCII)")
            }
            TextFormat::Ipv4 => "an IPv4 address such as 192.168.1.100".into(),
            TextFormat::Mac => "a MAC address such as 02-11-22-33-44-55, or nothing".into(),
        },
    }
}

/// What the program does with the value of a setting.
pub(super) fn purpose(def: &SettingDef) -> String {
    if def.in_queue() {
        let once = if def.action {
            ""
        } else {
            ". `settings set ID VALUE --apply` sends it once"
        };
        return format!("the Windows queue keeps it, see `queue-settings`{once}");
    }
    match def.apply {
        Apply::EscPos | Apply::Composite => "`settings apply` sends it to the printer".into(),
        Apply::Config => match group_of(def.id) {
            Some(group) => format!(
                "only `settings send-group {}` sends it to the printer",
                group_name(group)
            ),
            None => "stored in the profile only, nothing sends it to the printer".into(),
        },
        Apply::Stored => "stored in the profile only, nothing sends it to the printer".into(),
        Apply::Unsupported => {
            "stored in the profile only, because the RP332 does not support it".into()
        }
    }
}

pub(super) fn group_of(id: &str) -> Option<ConfigGroup> {
    ConfigGroup::ALL
        .into_iter()
        .find(|group| group.ids().contains(&id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_can_be_described() {
        for def in rongta_settings::SETTING_DEFS {
            assert!(!accepts(def).is_empty(), "{}", def.id);
            assert!(!purpose(def).is_empty(), "{}", def.id);
            // A name in the text must be one that send-group takes.
            if def.apply == Apply::Config {
                let group = group_of(def.id).unwrap();
                assert!(
                    purpose(def).contains(group_name(group).as_str()),
                    "{}",
                    def.id
                );
            }
        }
    }

    #[test]
    fn the_listing_has_no_value_the_profile_does_not_hold() {
        let mut settings = PrinterSettings::default();
        for def in rongta_settings::SETTING_DEFS {
            let text = shown(&settings, def);
            assert_eq!(def.in_queue(), text == IN_QUEUE, "{}", def.id);
            assert!(!text.is_empty(), "{}", def.id);
        }
        settings.set_text("wifi_ssid", " shop").unwrap();
        settings.set_text("wifi_key", "secret12").unwrap();
        let shown_id = |id| shown(&settings, rongta_settings::def(id).unwrap());
        assert_eq!(shown_id("wifi_ssid"), "\" shop\"");
        assert!(!shown_id("wifi_key").contains("secret"));
        let json = |id, secrets| {
            value_json(&settings, rongta_settings::def(id).unwrap(), secrets).to_string()
        };
        assert!(json("wifi_key", false).contains("\"value\":null"));
        assert!(json("wifi_key", false).contains("\"is_set\":true"));
        assert!(json("wifi_key", true).contains("secret12"));
        assert!(json("code_page", true).contains("\"value\":null"));
    }
}
