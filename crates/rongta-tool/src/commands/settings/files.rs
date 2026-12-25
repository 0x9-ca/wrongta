//! `settings import`, `export`, `validate`, `diff` and `copy`.

use std::path::Path;

use rongta_app::backup::{self, Addresses, Bundle};
use rongta_app::App;
use rongta_settings::{ini, ConfigGroup, PrinterSettings};

use super::{changes_json, other_printer, print_changes, report_saved, Profile};
use crate::error::Outcome;
use crate::json::object;
use crate::output::{self, detail, note, out, warning};
use crate::target::Target;

/// A settings file (`settings export`) or a backup (`backup`), read whole.
pub(super) struct SettingsFile {
    path: String,
    content: Content,
}

enum Content {
    Settings(ini::Loaded),
    Backup(Box<Bundle>),
}

impl SettingsFile {
    /// Read `path`. A file with a line that cannot be used is refused, and
    /// every such line is printed.
    pub(super) fn read(path: &str) -> Outcome<Self> {
        let text =
            ini::read_file(Path::new(path)).map_err(|e| format!("cannot read {path}: {e}"))?;
        let content = if is_backup(&text) {
            Content::Backup(Box::new(
                Bundle::from_text(&text).map_err(|e| format!("cannot use {path}: {e}"))?,
            ))
        } else {
            let loaded = ini::load(&text);
            if let [first, more @ ..] = &loaded.problems[..] {
                for problem in more {
                    detail!("{path}: {problem}");
                }
                return Err(format!("cannot use {path}: {first}").into());
            }
            Content::Settings(loaded)
        };
        Ok(SettingsFile {
            path: path.to_string(),
            content,
        })
    }

    /// `current` with the values of the file.
    fn merged_into(&self, current: &PrinterSettings) -> PrinterSettings {
        match &self.content {
            Content::Backup(bundle) => bundle.merged_into(current, Addresses::Restore),
            Content::Settings(loaded) => {
                let mut merged = current.clone();
                for id in &loaded.present {
                    if let Some(value) = loaded.settings.get(id) {
                        // It was valid in the file, so it is valid here.
                        let _ = merged.set(id, value.clone());
                    }
                }
                merged
            }
        }
    }
}

fn is_backup(text: &str) -> bool {
    let start = backup::FORMAT_MARKER.trim_end_matches(char::is_numeric);
    text.trim_start_matches('\u{feff}').starts_with(start)
}

/// Take the values of a file into the profile. Settings that the file does
/// not have keep their value.
pub(super) fn import(profile: &mut Profile, file: &SettingsFile) -> Outcome {
    let path = &file.path;
    let Content::Settings(loaded) = &file.content else {
        return Err(format!(
            "{path} is a backup. Use `wrongta-tool restore \"{path}\"`, which also restores the \
             settings of the print queue"
        )
        .into());
    };
    for message in &loaded.notes {
        warning!("{message}");
    }
    let app = profile.app();
    let before = app.settings.clone();
    let merged = file.merged_into(&before);
    // One by one, so that a value which another program saves at this moment
    // is kept unless the file has another one.
    for id in &loaded.present {
        if let Some(value) = merged.get(id) {
            app.set_setting(id, value.clone())?;
        }
    }
    let changes = backup::diff(&before, &app.settings);
    profile.save()?;
    note!("imported {path}");
    print_changes(&changes);

    let missing: Vec<&str> = rongta_settings::SETTING_DEFS
        .iter()
        .filter(|def| !def.in_queue() && !loaded.present.contains(&def.id))
        .map(|def| def.id)
        .collect();
    if !missing.is_empty() {
        note!(
            "Settings that are not in the file kept their value ({}). Run `settings reset` before \
             the import to start from the defaults",
            missing.len()
        );
    }
    output::document(object! { "changes" => changes_json(&changes), "not_in_file" => missing });
    Ok(())
}

pub(super) fn export(profile: &Profile, file: &str, with_secrets: bool) -> Outcome {
    let settings = &profile.device.app.settings;
    let text = if with_secrets {
        settings.to_ini()
    } else {
        settings.to_ini_without_secrets()
    };
    crate::files::write_to(file, text.as_bytes(), with_secrets)?;
    let left_out = left_out_secrets(settings, with_secrets);
    profile.document();
    output::document(object! { "file" => file, "left_out" => left_out });
    Ok(())
}

/// The secrets that a file is written without. The user is told, because the
/// file does not hold everything.
pub(super) fn left_out_secrets(settings: &PrinterSettings, with_secrets: bool) -> Vec<&'static str> {
    let secret = |def: &&rongta_settings::SettingDef| {
        !with_secrets && def.is_secret() && !settings.get_str(def.id).is_empty()
    };
    let defs = rongta_settings::SETTING_DEFS.iter().filter(secret);
    let left_out: Vec<&str> = defs.map(|def| def.id).collect();
    if !left_out.is_empty() {
        warning!(
            "{} was left out. Add --with-secrets to write it in plain text",
            left_out.join(", ")
        );
    }
    left_out
}

/// Read a backup, whole and checked.
pub(crate) fn read_backup(path: &str) -> Outcome<Bundle> {
    match SettingsFile::read(path)?.content {
        Content::Backup(bundle) => Ok(*bundle),
        Content::Settings(_) => Err(format!(
            "{path} is a settings file and not a backup. Use `wrongta-tool settings import --file \
             \"{path}\"`"
        )
        .into()),
    }
}

/// Check a file without using it. Needs no printer.
pub(super) fn validate(path: &str) -> Outcome {
    let file = SettingsFile::read(path)?;
    let (kind, notes) = match &file.content {
        Content::Backup(_) => ("backup", &[][..]),
        Content::Settings(loaded) => ("settings", &loaded.notes[..]),
    };
    for message in notes {
        warning!("{message}");
    }
    let settings = file.merged_into(&PrinterSettings::default());
    for group in ConfigGroup::ALL {
        if let Err(e) = settings.group_frames(group) {
            warning!(
                "the {} values cannot be sent to a printer: {e}",
                group.label()
            );
        }
        for hint in settings.group_hints(group) {
            warning!("{hint}");
        }
    }
    out!("{path} is a valid {kind} file");
    output::document(object! { "file" => path, "kind" => kind });
    Ok(())
}

/// Compare the profile with the built-in defaults, a file or the settings of
/// another printer.
pub(super) fn diff(
    profile: &Profile,
    target: &Target,
    file: Option<&SettingsFile>,
    printer: Option<&str>,
) -> Outcome {
    let app = &profile.device.app;
    // The defaults come first, because the question is what was changed.
    let (changes, before, after) = match (file, printer) {
        (Some(file), _) => (
            backup::diff(&app.settings, &file.merged_into(&app.settings)),
            profile.source(),
            file.path.clone(),
        ),
        (None, Some(wanted)) => {
            let other = other_app(app, target, wanted)?;
            (
                backup::diff(&app.settings, &other.settings),
                profile.source(),
                other.require_printer()?.port_name.clone(),
            )
        }
        (None, None) => (
            backup::diff(&PrinterSettings::default(), &app.settings),
            "built-in defaults".to_string(),
            profile.source(),
        ),
    };
    out!("{before} -> {after}");
    print_changes(&changes);
    profile.document();
    output::document(object! {
        "before" => before, "after" => after, "differences" => changes_json(&changes),
    });
    Ok(())
}

/// Copy the profile to another printer. That printer keeps its network
/// addresses: two printers with the same one disturb each other.
pub(super) fn copy(profile: &Profile, target: &Target, to: &str) -> Outcome {
    let source = &profile.device.app;
    let mut other = other_app(source, target, to)?;
    let port = other.require_printer()?.port_name.clone();
    if source
        .selected_printer()
        .is_some_and(|p| p.port_name == port)
    {
        return Err(format!("{port} is the printer to copy from").into());
    }
    let changes = Bundle::from_app(source).load_into(&mut other, Addresses::Keep);
    let saved = other.save_profile()?;
    report_saved(&saved, false);
    print_changes(&changes);
    note!("{port} kept its own network addresses. The printer itself was not changed");
    output::document(object! {
        "copied_from" => profile.source(), "copied_to" => port, "changes" => changes_json(&changes),
    });
    Ok(())
}

/// The settings of another printer, ready to be compared or saved.
fn other_app(source: &App, target: &Target, wanted: &str) -> Outcome<App> {
    let printer = other_printer(source, target, wanted)?;
    let mut app = App::new(&source.settings_dir);
    app.printers.push(printer);
    app.select(0);
    for warning in &app.load_warnings {
        warning!("{warning}");
    }
    let unreadable = app
        .profile_problem()
        .filter(|profile| profile.state == rongta_app::ProfileState::Unreadable);
    match unreadable.and_then(rongta_app::Profile::problem) {
        Some(problem) => Err(problem.into()),
        None => Ok(app),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_backup_is_told_from_a_settings_file() {
        let backup = Bundle::from_app(&App::new("")).to_text(false);
        assert!(is_backup(&backup));
        assert!(is_backup(&format!("\u{feff}{backup}")));
        // Also one of a newer version, whose error says so.
        assert!(is_backup("; wrongta-backup format 9\n"));
        assert!(!is_backup(&PrinterSettings::default().to_ini()));
        assert!(!is_backup(""));
    }
}
