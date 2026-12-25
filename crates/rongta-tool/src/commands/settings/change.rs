//! `settings set` and `apply`.

use rongta_settings::{parse_value, Apply, QueueStore, SettingDef, SettingValue};

use super::show::{find, group_of, purpose};
use super::Profile;
use crate::cli::{group_name, SendOptions};
use crate::error::{Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, note, out};

/// The `ID VALUE` pairs of `set`, checked before anything is loaded.
#[derive(Debug, PartialEq)]
pub(super) struct Changes {
    pairs: Vec<(&'static SettingDef, SettingValue)>,
    apply: bool,
}

impl Changes {
    pub(super) fn parse(words: &[String], apply: bool) -> Outcome<Self> {
        if !words.len().is_multiple_of(2) {
            return Err(Failure::usage(format!(
                "{} has no value: give pairs of a setting and its value. Quote a value with spaces",
                words.last().map_or("", |id| id)
            )));
        }
        let mut pairs: Vec<(&SettingDef, SettingValue)> = Vec::new();
        for pair in words.chunks_exact(2) {
            let def = find(&pair[0])?;
            let value = parse_value(def.id, &pair[1])?;
            if pairs.iter().any(|(known, _)| known.id == def.id) {
                return Err(Failure::usage(format!("{} is given twice", def.id)));
            }
            check_can_set(def, apply)?;
            pairs.push((def, value));
        }
        Ok(Changes { pairs, apply })
    }
}

/// Refuse a setting that `set`, or `set --apply`, cannot handle.
fn check_can_set(def: &SettingDef, apply: bool) -> Result<(), String> {
    let id = def.id;
    if def.in_queue() && (!apply || def.action) {
        let scope = match def.queue_store() {
            Some(QueueStore::PrinterProperty) => " --all-users",
            _ => "",
        };
        return Err(format!(
            "The Windows queue keeps this setting. To change it, run \
             `wrongta-tool queue-settings <queue> --set {id}=OPTION{scope}`. \
             The command without --set lists the options."
        ));
    }
    if !apply {
        return Ok(());
    }
    Err(match def.apply {
        Apply::Config => {
            let group = group_of(id)
                .ok_or_else(|| format!("No configuration group is defined for {id}."))?;
            format!(
                "--apply cannot send {id}, because the printer keeps it in its own configuration. \
                 Save it without --apply, then send the whole {} group with \
                 `wrongta-tool settings send-group {}`.",
                group.label(),
                group_name(group)
            )
        }
        Apply::Unsupported => format!("The RP332 does not support {id}."),
        Apply::Stored => format!("The profile stores {id} without a printer command."),
        Apply::Composite => format!("The mode settings contain no command for {id}."),
        Apply::EscPos if def.action => {
            format!("{id} triggers a physical action that --apply cannot send.")
        }
        Apply::EscPos => return Ok(()),
    })
}

pub(super) fn set(profile: &mut Profile, changes: &Changes, options: &SendOptions) -> Outcome {
    for (def, value) in &changes.pairs {
        profile.app().set_setting(def.id, value.clone())?;
    }
    // Built before anything is saved, so that a value without a command
    // changes nothing.
    let data = changes
        .apply
        .then(|| mode_commands(profile, changes))
        .transpose()?;
    if let Some(data) = data.as_ref().filter(|_| options.diverts()) {
        return profile.divert(options, data);
    }

    let (queue, own): (Vec<_>, Vec<_>) = changes.pairs.iter().partition(|(def, _)| def.in_queue());
    if !own.is_empty() {
        profile.save()?;
    }
    let mut list = Vec::new();
    for (def, _) in &changes.pairs {
        out!("{}", profile.device.app.setting_label(def.id));
        // Without this a user would expect the printer to follow.
        if def.apply != Apply::EscPos {
            note!("note: {}: {}", def.id, purpose(def));
        }
        list.push(
            object! { "id" => def.id, "text" => profile.device.app.settings.display(def.id) },
        );
    }
    output::document(object! { "settings" => list });

    let Some(data) = data else { return Ok(()) };
    profile
        .device
        .run(|app, backend| app.write(backend, &data))?;
    output::document(object! { "bytes_sent" => data.len() });
    let names = |list: &[&(&'static SettingDef, SettingValue)]| -> String {
        list.iter()
            .map(|(def, _)| def.id)
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !own.is_empty() {
        note!(
            "The tool sent the profile's mode settings, including {}, to the printer.",
            names(&own)
        );
    }
    if !queue.is_empty() {
        note!(
            "The tool sent the profile's mode settings and {ids} to the printer. \
             The Windows queue stores {ids}, so this command did not save it.",
            ids = names(&queue)
        );
    }
    Ok(())
}

/// What `set --apply` sends: the mode settings of the profile, then the
/// settings among `changes` that the profile does not hold.
fn mode_commands(profile: &Profile, changes: &Changes) -> Result<Vec<u8>, String> {
    let settings = &profile.device.app.settings;
    let mut data = settings.to_escpos();
    for (def, _) in &changes.pairs {
        let command = rongta_settings::escpos_command(def.id, settings.get_u32(def.id), settings)
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| {
                format!(
                    "No printer command is available for this value of {}.",
                    def.id
                )
            })?;
        if def.in_queue() {
            data.extend_from_slice(&command);
        }
    }
    Ok(data)
}

/// Send the mode settings of the profile.
pub(super) fn apply(profile: &mut Profile, options: &SendOptions) -> Outcome {
    if options.diverts() {
        return profile.divert(options, &profile.device.app.settings.to_escpos());
    }
    let printer = profile.app().require_printer()?.port_name.clone();
    profile
        .device
        .run(|app, backend| app.apply_settings(backend))?;
    out!("The tool sent the profile's mode settings to {printer}.");
    let sent: Vec<Json> = mode_settings()
        .map(|def| {
            let text = profile.device.app.settings.display(def.id);
            out!("  {:<28} {text}", def.id);
            object! { "id" => def.id, "text" => text }
        })
        .collect();
    profile.document();
    output::document(object! { "sent" => sent });
    Ok(())
}

/// The settings that [`rongta_settings::PrinterSettings::to_escpos`] sends.
fn mode_settings() -> impl Iterator<Item = &'static SettingDef> {
    rongta_settings::SETTING_DEFS
        .iter()
        .filter(|def| def.apply == Apply::EscPos && !def.action && !def.in_queue())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Kind;

    fn parse(words: &[&str], apply: bool) -> Result<Vec<&'static str>, Failure> {
        let words: Vec<String> = words.iter().map(|w| w.to_string()).collect();
        Changes::parse(&words, apply).map(|c| c.pairs.iter().map(|(def, _)| def.id).collect())
    }

    #[test]
    fn queue_settings_are_only_for_apply() {
        let err = parse(&["code_page", "16"], false).unwrap_err().message;
        assert!(err.contains("Windows queue"), "{err}");
        assert!(err.contains("wrongta-tool queue-settings <queue> --set code_page=OPTION"));
        assert!(err.contains("without --set lists the options"));
        assert_eq!(parse(&["code_page", "16"], true), Ok(vec!["code_page"]));
        for apply in [false, true] {
            let err = parse(&["code_page", "invalid"], apply).unwrap_err();
            assert_eq!(
                err.message,
                parse_value("code_page", "invalid").unwrap_err()
            );
        }
        // Actions are never part of what --apply sends.
        for id in ["feed_mm", "cut_mode", "buzzer", "drawer_kick"] {
            assert!(
                rongta_settings::in_queue(id) && rongta_settings::is_action(id),
                "{id}"
            );
            let err = parse(&[id, "1"], true).unwrap_err().message;
            assert!(err.contains("Windows queue"), "{id}: {err}");
        }
        // The two printer properties belong to every user of the queue.
        let err = parse(&["panel_buttons", "on"], false).unwrap_err().message;
        assert!(
            err.contains("--set panel_buttons=OPTION --all-users"),
            "{err}"
        );
    }

    #[test]
    fn apply_refuses_what_it_cannot_send() {
        for (id, value, reason) in [
            ("density", "3", "does not support"),
            ("auto_cut", "on", "without a printer command"),
            ("black_mark", "on", "send-group black-mark"),
            ("paper_save_top", "on", "send-group paper-save"),
            ("print_width_mode", "80", "send-group print-width-mode"),
            ("network_dhcp", "on", "send-group ethernet-address"),
            (
                "network_mac",
                "02-11-22-33-44-55",
                "send-group ethernet-mac-address",
            ),
            ("alarm_beep", "on", "send-group sound-and-light-alarm"),
        ] {
            let err = parse(&[id, value], true).unwrap_err().message;
            assert!(err.contains(reason), "{id}: {err}");
            // One of them stops the others too.
            assert!(parse(&["paper_width", "58", id, value], true).is_err());
            assert!(
                parse(&["paper_width", "58", id, value], false).is_ok(),
                "{id}"
            );
        }
    }

    #[test]
    fn pairs_are_complete_and_given_once() {
        for words in [
            &["density"][..],
            &["density", "3", "speed"],
            &["density", "3", "density", "4"],
        ] {
            assert_eq!(
                parse(words, false).unwrap_err().kind,
                Kind::Usage,
                "{words:?}"
            );
        }
        let err = parse(&["densitty", "3"], false).unwrap_err().message;
        assert!(err.contains("unknown setting densitty"), "{err}");
    }

    #[test]
    fn apply_names_every_setting_it_sends() {
        // The bytes depend on exactly the settings that `apply` names.
        let default = rongta_settings::PrinterSettings::default();
        for def in rongta_settings::SETTING_DEFS {
            let changes = rongta_settings::option_values(def)
                .into_iter()
                .any(|value| {
                    let mut other = default.clone();
                    other.set_u32(def.id, value).is_ok() && other.to_escpos() != default.to_escpos()
                });
            let named = mode_settings().any(|named| named.id == def.id);
            assert_eq!(changes, named, "{}", def.id);
        }
    }
}
