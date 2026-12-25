//! `settings`: the saved settings of a printer.
//!
//! The settings are the INI profile of the user who runs the program. The
//! legacy store `HKLM\SOFTWARE\wrongta\Ports` is neither read nor written.

mod change;
mod files;
mod group;
mod setup;
mod show;

pub(super) use files::read_backup;
pub(super) use setup::{backup, restore};

use std::path::{Path, PathBuf};

use rongta_app::backup::SettingChange;
use rongta_app::{default_settings_dir, App, ProfileState, SavedProfile};
use rongta_usb::{DeviceId, UsbPrinter, PORT_PREFIX};

use crate::cli::{Cli, SendOptions, SettingsAction, SettingsArgs};
use crate::delivery::divert;
use crate::error::{Failure, Kind, Outcome};
use crate::json::{object, Json};
use crate::output::{self, note, out, warning};
use crate::select::{id_option, select_index, Selector};
use crate::target::{Device, Target};

pub(crate) fn settings(cli: &Cli, target: &Target, args: &SettingsArgs) -> Outcome {
    // Everything that can be wrong on the command line is checked before
    // the printers are listed.
    let whose = Whose::new(target, args)?;
    match &args.action {
        SettingsAction::Describe { setting } => show::describe(setting.as_deref()),
        SettingsAction::Validate { file } => files::validate(file),
        SettingsAction::List | SettingsAction::Load => {
            show::list(&Profile::open(cli, target, whose)?)
        }
        SettingsAction::Get {
            setting,
            with_secrets,
        } => {
            let def = show::readable(setting, *with_secrets)?;
            show::get(&Profile::open(cli, target, whose)?, def)
        }
        SettingsAction::Diff { file, printer } => {
            let other = file.as_deref().map(files::SettingsFile::read).transpose()?;
            let profile = Profile::open(cli, target, whose)?;
            files::diff(&profile, target, other.as_ref(), printer.as_deref())
        }
        SettingsAction::Set {
            pairs,
            apply,
            options,
        } => {
            options.check()?;
            if options.diverts() && !apply {
                return Err(Failure::usage(
                    "--output and --dry-run need --apply, because `set` sends nothing without it",
                ));
            }
            let changes = change::Changes::parse(pairs, *apply)?;
            change::set(&mut Profile::open(cli, target, whose)?, &changes, options)
        }
        SettingsAction::Apply(options) => {
            options.check()?;
            change::apply(&mut Profile::open(cli, target, whose)?, options)
        }
        SettingsAction::SendGroup {
            group,
            confirm,
            options,
        } => {
            options.check()?;
            group::check_confirmation(*group, *confirm)?;
            let mut profile = Profile::open(cli, target, whose)?;
            group::send(&mut profile, *group, confirm.is_some(), options)
        }
        SettingsAction::Save => {
            let mut profile = Profile::open(cli, target, whose)?;
            profile.save()
        }
        SettingsAction::Reset => {
            let mut profile = Profile::open(cli, target, whose)?;
            profile.app().reset_settings();
            profile.save()?;
            note!("settings reset to defaults");
            Ok(())
        }
        SettingsAction::Import { file } => {
            let new = files::SettingsFile::read(file)?;
            let mut profile = Profile::load(cli, target, whose)?;
            // Nothing to warn about when this is the file with the settings.
            if let Some(other) = OtherName::find(&profile.device.app) {
                if !same_file(&other.path, Path::new(file)) {
                    warning!("{}", other.notice);
                }
            }
            files::import(&mut profile, &new)
        }
        SettingsAction::Export { file, with_secrets } => {
            crate::files::check(file)?;
            files::export(&Profile::open(cli, target, whose)?, file, *with_secrets)
        }
        SettingsAction::Copy { to } => files::copy(&Profile::open(cli, target, whose)?, target, to),
    }
}

/// Whose settings a command uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Whose {
    /// `--default`: the default profile, whatever is connected.
    Default,
    /// The profile of the chosen or only printer. Without a printer the
    /// default profile.
    PrinterOrDefault,
    /// The profile of the chosen or only printer, which has to be connected.
    Printer,
}

impl Whose {
    fn new(target: &Target, args: &SettingsArgs) -> Outcome<Self> {
        let printer = match &args.action {
            SettingsAction::Load => true,
            SettingsAction::Apply(options)
            | SettingsAction::SendGroup { options, .. }
            | SettingsAction::Set {
                apply: true,
                options,
                ..
            } => !options.diverts(),
            SettingsAction::Describe { .. }
            | SettingsAction::Validate { .. }
            | SettingsAction::List
            | SettingsAction::Get { .. }
            | SettingsAction::Diff { .. }
            | SettingsAction::Set { apply: false, .. }
            | SettingsAction::Save
            | SettingsAction::Reset
            | SettingsAction::Import { .. }
            | SettingsAction::Export { .. }
            | SettingsAction::Copy { .. } => false,
        };
        if !args.default_profile {
            return Ok(if printer {
                Whose::Printer
            } else {
                Whose::PrinterOrDefault
            });
        }
        if printer {
            return Err(Failure::usage(
                "--default cannot be used here: this command needs a printer. Nothing was done",
            ));
        }
        if *target != Target::Usb(Selector::Any) {
            return Err(Failure::usage(
                "--default cannot be used together with an option that chooses a printer. Nothing \
                 was done",
            ));
        }
        Ok(Whose::Default)
    }
}

/// The settings a command works on, and the way to their printer.
struct Profile {
    device: Device,
    whose: Whose,
}

impl Profile {
    /// Load the settings, and say so when others were found that can belong
    /// to the printer.
    fn open(cli: &Cli, target: &Target, whose: Whose) -> Outcome<Self> {
        let profile = Self::load(cli, target, whose)?;
        if let Some(other) = OtherName::find(&profile.device.app) {
            warning!("{}", other.notice);
        }
        Ok(profile)
    }

    /// [`Profile::open`] without that warning, for a command that says it in
    /// another way. Fails when the file of the settings exists but cannot be
    /// read, because the command would then pass on defaults as the saved
    /// values.
    fn load(cli: &Cli, target: &Target, whose: Whose) -> Outcome<Self> {
        let mut app = App::new(default_settings_dir());
        app.timeout = cli.timeout();
        let mut backend = target.backend()?;
        if whose == Whose::Default {
            if let Some(profile) = app.load_default_profile() {
                app.settings = app.take_profile(profile);
            }
        } else {
            if let Err(e) = app.refresh(backend.as_mut()) {
                if whose == Whose::Printer || target.selector().is_explicit() {
                    return Err(e.into());
                }
                warning!("{e}; using the default profile");
            }
            if whose == Whose::Printer
                || target.selector().is_explicit()
                || !app.printers.is_empty()
            {
                let index = target.choose(&app.printers)?;
                app.select(index);
            }
        }
        if let Some(notice) = app.old_profiles_notice() {
            warning!("{notice}");
        }
        for warning in &app.load_warnings {
            warning!("{warning}");
        }
        if let Some(problem) = app
            .profile_problem()
            .filter(|profile| profile.state == ProfileState::Unreadable)
            .and_then(rongta_app::Profile::problem)
        {
            return Err(problem.into());
        }
        Ok(Profile {
            device: Device { app, backend },
            whose,
        })
    }

    fn app(&mut self) -> &mut App {
        &mut self.device.app
    }

    /// The port name of the printer the settings are for. `None` for the
    /// default profile.
    fn port(&self) -> Option<&str> {
        self.device
            .app
            .selected_printer()
            .map(|p| p.port_name.as_str())
    }

    /// Where the values come from, for the user.
    fn source(&self) -> String {
        let app = &self.device.app;
        let file = app.settings_source();
        let default = app.default_profile_path();
        match (self.port(), file) {
            (Some(port), Some(file)) if file == default => {
                format!("none saved for {port} (using {})", default.display())
            }
            (Some(port), None) => format!("none saved for {port} (using the built-in defaults)"),
            (_, Some(file)) => file.display().to_string(),
            (None, None) => "no default profile saved (using the built-in defaults)".into(),
        }
    }

    /// The JSON fields that say whose settings these are.
    fn document(&self) {
        output::document(object! {
            "printer" => self.port(),
            "profile" => self.device.app.settings_source().map(|p| p.display().to_string()),
        });
    }

    /// Do what `options` ask for in place of sending `data`, which these
    /// settings gave.
    fn divert(&self, options: &SendOptions, data: &[u8]) -> Outcome {
        self.document();
        if options.output.as_deref() != Some("-") {
            note!("settings: {}", self.source());
        }
        divert(options, data, |_| Ok(()))
    }

    /// Store the settings: in the printer's file, or in the default profile.
    fn save(&mut self) -> Outcome {
        if let Some(notice) = rongta_app::elevate::run_account()
            .ok()
            .and_then(|a| a.notice())
        {
            warning!("{notice}");
        }
        let default = self.port().is_none();
        if default && self.whose != Whose::Default {
            warning!(
                "no printer is connected, so this changes the default profile. Use --default if \
                 that is what you want"
            );
        }
        let app = self.app();
        let saved = if default {
            app.save_default_profile()?
        } else {
            app.save_profile()?
        };
        report_saved(&saved, default);
        self.document();
        Ok(())
    }
}

/// Settings that were saved for the printer under its other name
/// ([`App::other_identity_profile`]). Without them a command works with
/// defaults, which look like saved values.
struct OtherName {
    path: PathBuf,
    /// What the user should know, without a full stop at the end.
    notice: String,
    /// `--id ...` for the printer that the command works on.
    printer: String,
}

impl OtherName {
    fn find(app: &App) -> Option<Self> {
        let path = app.other_identity_profile()?.path;
        let printer = app.selected_printer()?;
        let option = id_option(&printer.id);
        let notice = format!(
            "no settings are saved for {}. Settings under another name of this printer were \
             found. They can belong to another printer with the same serial number, so they are \
             not used. If they are for this printer, take them over with `wrongta-tool settings \
             import {option} --file \"{}\"`",
            printer.port_name,
            path.display()
        );
        Some(OtherName {
            path,
            notice,
            printer: option,
        })
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Say where the settings went, and what else happened to the file.
fn report_saved(saved: &SavedProfile, default: bool) {
    let path = saved.path.display();
    if default {
        note!("saved the default profile to {path}");
    } else {
        note!("saved settings to {path}");
    }
    if let Some(copy) = &saved.copy {
        out!(
            "kept the earlier file as {}, because it had lines that could not be used",
            copy.display()
        );
    }
    if !saved.taken_over.is_empty() {
        warning!(
            "another program had changed {} in the meantime. Its values were kept",
            saved.taken_over.join(", ")
        );
    }
    output::document(object! {
        "saved_to" => path.to_string(),
        "earlier_file" => saved.copy.as_ref().map(|p| p.display().to_string()),
    });
}

/// A value in a line of text. Nobody would see that it is empty or has spaces
/// at its ends.
fn visible(value: &str) -> String {
    let spaces = value.starts_with(char::is_whitespace) || value.ends_with(char::is_whitespace);
    if value.is_empty() || spaces {
        format!("{value:?}")
    } else {
        value.into()
    }
}

/// Print a list of differences, or say that there are none.
fn print_changes(changes: &[SettingChange]) {
    for change in changes {
        let (before, after) = (visible(&change.before), visible(&change.after));
        out!("  {:<28} {before} -> {after}", change.id);
    }
    if changes.is_empty() {
        note!("no differences");
    }
}

fn changes_json(changes: &[SettingChange]) -> Vec<Json> {
    changes
        .iter()
        .map(|c| {
            object! {
                "id" => c.id, "label" => c.label, "before" => &c.before, "after" => &c.after,
            }
        })
        .collect()
}

/// Another printer than the one a command works on, by its identity or port
/// name. It has to be connected or to have saved settings: with a mistyped
/// name nothing may be written.
fn other_printer(app: &App, target: &Target, wanted: &str) -> Outcome<UsbPrinter> {
    let listed;
    let connected = if app.printers.is_empty() {
        listed = target.printers().unwrap_or_default();
        &listed
    } else {
        &app.printers
    };
    if let Some(printer) = connected.iter().find(|p| p.port_name == wanted) {
        return Ok(printer.clone());
    }
    let failure = match select_index(connected, Selector::Id(wanted)) {
        Ok(index) => return Ok(connected[index].clone()),
        Err(failure) => failure,
    };
    let id = wanted.parse::<DeviceId>().ok();
    // Several connected printers have this serial number. Its settings file
    // could belong to any of them.
    let shared = connected.iter().any(|p| {
        p.serial_id()
            .is_some_and(|s| Some(&s) == id.as_ref() || s.token() == wanted)
    });
    let name = match &id {
        Some(id) => id.port_name(),
        None if wanted.starts_with(PORT_PREFIX) => wanted.to_string(),
        None => format!("{PORT_PREFIX}{wanted}"),
    };
    if !shared && rongta_app::load_port_profile(&app.settings_dir, &name, None).is_some() {
        let mut printer = UsbPrinter::new(String::new(), String::new(), 0, 0, None);
        printer.port_name = name;
        return Ok(printer);
    }
    Err(Failure::new(
        Kind::NoPrinter,
        format!("{failure}\nNo settings are saved for {wanted:?} either"),
    ))
}
