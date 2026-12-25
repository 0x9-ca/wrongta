//! `settings`: the saved settings of a printer.

use rongta_app::{default_settings_dir, App, Backend};
use rongta_settings::Section;

use crate::cli::{Cli, SettingsAction};
use crate::error::Outcome;
use crate::output::{out, warning};
use crate::target::Target;

/// Build an [`App`] for the settings commands.
///
/// Load the user's INI profile for the selected printer or the default
/// profile when no printer is connected. With several printers connected,
/// the caller must select one with `--port` or `--id`.
pub(crate) fn settings_app(cli: &Cli, target: &Target) -> Outcome<(App, Box<dyn Backend>)> {
    let selector = target.selector();
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    let mut backend = target.backend()?;
    if let Err(e) = app.refresh(backend.as_mut()) {
        if selector.is_explicit() {
            return Err(e.into());
        }
        warning!("{e}; using the default profile");
    }
    if selector.is_explicit() || !app.printers.is_empty() {
        let index = target.choose(&app.printers)?;
        app.select(index);
    }
    for warning in &app.load_warnings {
        warning!("{warning}");
    }
    // The settings are this user's profile only: the legacy store
    // HKLM\SOFTWARE\wrongta\Ports is neither read nor written.
    Ok((app, backend))
}

/// Store the current settings in the user's profile: the selected port's
/// INI file, or the default profile without a printer. Returns the port.
pub(crate) fn save_local(app: &mut App) -> Result<Option<String>, String> {
    match app.selected_printer().map(|p| p.port_name.clone()) {
        Some(port) => {
            app.save_settings()?;
            out!("saved settings to {}", app.settings_path(&port).display());
            Ok(Some(port))
        }
        None => {
            app.save_default_settings()?;
            out!(
                "saved the default profile to {}",
                app.default_profile_path().display()
            );
            Ok(None)
        }
    }
}

/// Store the settings in the user's profile (see [`save_local`]).
pub(crate) fn persist(app: &mut App) -> Result<(), String> {
    save_local(app).map(|_| ())
}

pub(crate) fn print_settings(app: &App) {
    for section in Section::ALL {
        out!("[{}]", section.key());
        for def in rongta_settings::defs_in(section) {
            out!("  {:<28} {}", def.id, app.settings.display(def.id));
        }
    }
}

pub(crate) fn set_one(
    app: &mut App,
    id: &str,
    value: &str,
    apply: bool,
    send: impl FnOnce(&mut App, &[u8]) -> Result<(), String>,
) -> Result<(), String> {
    use rongta_settings::{Apply, ConfigGroup};

    let parsed = rongta_settings::parse_value(id, value)?;
    let def = rongta_settings::def(id).ok_or_else(|| format!("unknown setting {id}"))?;
    let queue = def.in_queue();
    if queue && (!apply || def.action) {
        let scope = match def.queue_store() {
            Some(rongta_settings::QueueStore::PrinterProperty) => " --all-users",
            _ => "",
        };
        return Err(format!(
            "The Windows queue keeps this setting. To change it, run \
             `wrongta-tool queue-settings <queue> --set {id}=OPTION{scope}`. \
             The command without --set lists the options."
        ));
    }
    if apply {
        match def.apply {
            Apply::Config => {
                let group = ConfigGroup::ALL
                    .into_iter()
                    .find(|group| group.ids().contains(&id))
                    .ok_or_else(|| format!("No configuration group is defined for {id}."))?;
                let label = group.label();
                return Err(format!(
                    "Only the GUI sends settings for the {label} group because it shows the exact \
                     bytes and a warning before sending anything. Check all values in the group \
                     first, then use the GUI's \"Apply {label}\" button."
                ));
            }
            Apply::Unsupported => return Err(format!("The RP332 does not support {id}.")),
            Apply::Stored => {
                return Err(format!("The profile stores {id} without a printer command."));
            }
            Apply::Composite => {
                return Err(format!("The mode settings contain no command for {id}."));
            }
            Apply::EscPos if def.action => {
                return Err(format!("{id} triggers a physical action that --apply cannot send."));
            }
            Apply::EscPos => {}
        }
        app.require_printer()?;
    }
    app.set_setting(id, parsed)?;
    let mut data = Vec::new();
    if apply {
        let command = rongta_settings::escpos_command(id, app.settings.get_u32(id), &app.settings)
            .filter(|bytes| !bytes.is_empty())
            .ok_or_else(|| format!("No printer command is available for this value of {id}."))?;
        data = app.settings.to_escpos();
        if queue {
            data.extend_from_slice(&command);
        }
    }
    if !queue {
        save_local(app)?;
    }
    out!("{}", app.setting_label(id));
    if apply {
        send(app, &data)?;
        if queue {
            out!(
                "The tool sent the profile's mode settings and {id} to the printer. \
                 The Windows queue stores {id}, so this command did not save it."
            );
        } else {
            out!("The tool sent the profile's mode settings, including {id}, to the printer.");
        }
    }
    Ok(())
}

pub(crate) fn settings_command(cli: &Cli, target: &Target, action: &SettingsAction) -> Outcome {
    let (mut app, mut backend) = settings_app(cli, target)?;
    match action {
        SettingsAction::List => {
            print_settings(&app);
            Ok(())
        }
        SettingsAction::Apply => {
            let port = app.require_printer()?.port_name.clone();
            app.apply_settings(backend.as_mut())?;
            out!("The tool sent the profile's mode settings to {port}.");
            Ok(())
        }
        SettingsAction::Save => Ok(persist(&mut app)?),
        SettingsAction::Load => {
            let port = app.require_printer()?.port_name.clone();
            if let Some(profile) = app.load_profile(&port) {
                out!("profile: {}", profile.path.display());
            } else {
                out!(
                    "profile: none saved for {port} (using {})",
                    app.default_profile_path().display()
                );
            }
            print_settings(&app);
            Ok(())
        }
        SettingsAction::Export { file } => {
            std::fs::write(file, app.settings.to_ini())
                .map_err(|e| format!("cannot write {file}: {e}"))?;
            out!("wrote {file}");
            Ok(())
        }
        SettingsAction::Import { file } => {
            let text =
                std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
            let (settings, notes) = rongta_settings::PrinterSettings::from_ini_with_notes(&text)
                .map_err(|e| format!("cannot import {file}: {e}"))?;
            for note in notes {
                warning!("{note}");
            }
            app.settings = settings;
            app.dirty = true;
            out!("imported {file}");
            Ok(persist(&mut app)?)
        }
        SettingsAction::Set {
            setting: id,
            value,
            apply,
        } => Ok(set_one(&mut app, id, value, *apply, |app, data| {
            app.write(backend.as_mut(), data)
        })?),
        SettingsAction::Reset => {
            app.reset_settings();
            out!("settings reset to defaults");
            Ok(persist(&mut app)?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::UsbPrinter;

    #[test]
    fn queue_settings_require_apply_and_never_write_a_profile() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-queue-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        let err = set_one(&mut app, "code_page", "16", false, |_, _| unreachable!()).unwrap_err();
        assert!(err.contains("Windows queue"));
        assert!(err.contains("wrongta-tool queue-settings <queue> --set code_page=OPTION"));
        assert!(err.contains("without --set lists the options"));
        assert!(!app.default_profile_path().exists());
        for apply in [false, true] {
            let err = set_one(&mut app, "code_page", "invalid", apply, |_, _| unreachable!()).unwrap_err();
            assert_eq!(err, rongta_settings::parse_value("code_page", "invalid").unwrap_err());
        }
        assert_eq!(
            set_one(&mut app, "code_page", "16", true, |_, _| unreachable!()).unwrap_err(),
            "no printer connected"
        );
        // Actions are never part of what --apply sends.
        for id in ["feed_mm", "cut_mode", "buzzer", "drawer_kick"] {
            assert!(rongta_settings::in_queue(id) && rongta_settings::is_action(id), "{id}");
            let err = set_one(&mut app, id, "1", true, |_, _| unreachable!()).unwrap_err();
            assert!(err.contains("Windows queue"), "{id}: {err}");
        }
        // The two printer properties belong to every user of the queue.
        let err = set_one(&mut app, "panel_buttons", "on", false, |_, _| unreachable!()).unwrap_err();
        assert!(err.contains("--set panel_buttons=OPTION --all-users"), "{err}");
        app.printers.push(UsbPrinter::new(
            "test".into(), "GD100000000000001".into(), 0x0fe6, 0x811e, None,
        ));
        app.selected = Some(0);
        let mut sent = false;
        set_one(&mut app, "code_page", "16", true, |app, data| {
            sent = true;
            let mut expected = app.settings.to_escpos();
            expected.extend_from_slice(&[0x1b, 0x74, 16]);
            assert_eq!(data, expected);
            Ok(())
        }).unwrap();
        assert!(sent);
        assert!(!dir.exists());
    }

    #[test]
    fn local_settings_still_save_and_apply_requires_a_printer_before_saving() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-local-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        for (id, value, reason) in [
            ("density", "3", "does not support"),
            ("auto_cut", "on", "without a printer command"),
            ("paper_width", "58", "no printer connected"),
        ] {
            let err = set_one(&mut app, id, value, true, |_, _| unreachable!()).unwrap_err();
            assert!(err.contains(reason), "{err}");
            assert!(!app.dirty);
        }
        for (id, value, label) in [
            ("black_mark", "on", "black mark"),
            ("paper_save_top", "on", "paper save"),
            ("print_width_mode", "80", "print width mode"),
            ("network_dhcp", "on", "Ethernet address"),
            ("network_mac", "02-11-22-33-44-55", "Ethernet MAC address"),
            ("alarm_beep", "on", "sound and light alarm"),
        ] {
            let err = set_one(&mut app, id, value, true, |_, _| unreachable!()).unwrap_err();
            assert_eq!(
                err,
                format!(
                    "Only the GUI sends settings for the {label} group because it shows the exact \
                     bytes and a warning before sending anything. Check all values in the group \
                     first, then use the GUI's \"Apply {label}\" button."
                )
            );
            assert!(!app.dirty);
        }
        assert!(!app.default_profile_path().exists());
        set_one(&mut app, "density", "3", false, |_, _| unreachable!()).unwrap();
        let text = std::fs::read_to_string(app.default_profile_path()).unwrap();
        assert!(text.contains("density=3"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn persist_writes_only_the_users_profile() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = App::new(&dir);
        persist(&mut app).unwrap();
        // Without a printer the default profile is saved, and nothing else
        // is written (the legacy Ports store is not used at all).
        assert!(app.default_profile_path().is_file());
        let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
