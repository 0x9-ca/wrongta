//! Settings of a printer as one text file, to keep, compare or put on a
//! replacement printer.
//!
//! A [`Bundle`] holds the settings profile and, if asked for, the settings
//! of one Windows print queue. The text looks like a settings file with a
//! few more sections:
//!
//! ```text
//! ; wrongta-backup format 1
//! ; rongta-settings format 2
//!
//! [backup]
//! program=0.4.0
//! printer=RongtaUSB PORT:SN-12345678
//! model=RP332
//!
//! [base]
//! ...
//!
//! [queue]
//! name=Till
//! driver=Rongta Receipt 80mm
//! scope=current-user
//!
//! [queue_settings]
//! cut_mode=Partial
//! drawer_kick=V0
//! ```
//!
//! Reading a file is strict, because it may come from anywhere: every line
//! has to be understood before anything is used. Nothing here writes by
//! itself. [`Bundle::load_into`] fills the settings of an [`App`], which the
//! user then saves as usual, and [`restore_queue`] uses the same functions
//! as the queue settings page.
//!
//! A backup covers only Wrongta's settings. It leaves out paper size,
//! sharing and permissions of the queue, the logos stored in the printer,
//! and what the printer itself remembers. The configuration groups are
//! values in the profile, and the user still has to send them.

use std::collections::BTreeSet;
use std::fmt::Write;

use rongta_settings::{ini, queue_defs, ConfigGroup, PrinterSettings, QueueStore};
use rongta_usb::UsbPrinter;

use crate::jobs::Queue;
use crate::printer_props::{self, PrinterProps, PropsReport};
use crate::queue::{self, QueueSettings, Scope, WriteReport};
use crate::App;

/// First line of a backup.
pub const FORMAT_MARKER: &str = "; wrongta-backup format 1";
const MARKER_START: &str = "; wrongta-backup format ";

/// Largest text accepted. A backup has a few kilobytes.
pub const MAX_BYTES: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Differences between two profiles
// ---------------------------------------------------------------------------

/// A setting with two different values, in words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingChange {
    pub id: &'static str,
    pub label: &'static str,
    /// For a secret setting only whether it is set.
    pub before: String,
    pub after: String,
}

/// The profile settings whose values differ, in table order. Settings that
/// the Windows queue keeps are not part of a profile and are left out.
/// Secret values are never shown.
pub fn diff(before: &PrinterSettings, after: &PrinterSettings) -> Vec<SettingChange> {
    let secret = |settings: &PrinterSettings, id: &str, other: &str| {
        let value = settings.get_str(id);
        match (value.is_empty(), other.is_empty()) {
            (true, _) => "not set",
            (false, true) => "set",
            (false, false) => "set to another value",
        }
        .to_string()
    };
    let shown = |settings: &PrinterSettings, def: &rongta_settings::SettingDef| {
        let text = settings.display(def.id);
        if text.is_empty() {
            "(empty)".to_string()
        } else {
            text
        }
    };
    rongta_settings::SETTING_DEFS
        .iter()
        .filter(|def| !def.in_queue() && before.get(def.id) != after.get(def.id))
        .map(|def| {
            let (before, after) = if def.is_secret() {
                (
                    secret(before, def.id, ""),
                    secret(after, def.id, before.get_str(def.id)),
                )
            } else {
                (shown(before, def), shown(after, def))
            };
            SettingChange {
                id: def.id,
                label: def.label,
                before,
                after,
            }
        })
        .collect()
}

/// The groups of settings that the printer keeps itself and that `changes`
/// touches. A saved profile alone does not change them.
pub fn changed_groups(changes: &[SettingChange]) -> impl Iterator<Item = ConfigGroup> + '_ {
    let touched = |group: &ConfigGroup| changes.iter().any(|c| group.ids().contains(&c.id));
    ConfigGroup::ALL.into_iter().filter(touched)
}

// ---------------------------------------------------------------------------
// Queue settings
// ---------------------------------------------------------------------------

/// The Wrongta settings of one Windows queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueBackup {
    /// Name and driver of the queue they came from, for information.
    pub name: String,
    pub driver: String,
    /// Whether these are one user's settings or the default for all.
    pub scope: Scope,
    /// Print ticket settings: (setting id, option name).
    pub ticket: Vec<(&'static str, String)>,
    /// Printer properties: (setting id, `V0` or `V1`). They always apply to
    /// every user.
    pub properties: Vec<(&'static str, String)>,
}

impl QueueBackup {
    /// Read the settings of `queue` from Windows.
    pub fn read(queue: &Queue, scope: Scope) -> Result<Self, String> {
        let settings = queue::read_scope(&queue.name, scope)?;
        let properties = printer_props::read(&queue.name)?;
        Ok(Self::new(queue, scope, &settings, &properties))
    }

    /// The backup of settings that were already read.
    pub fn new(
        queue: &Queue,
        scope: Scope,
        settings: &QueueSettings,
        properties: &PrinterProps,
    ) -> Self {
        QueueBackup {
            name: queue.name.clone(),
            driver: queue.driver.clone(),
            scope,
            ticket: settings.selected.clone(),
            properties: properties.values.clone(),
        }
    }

    /// What has to change in a queue with the settings `current` and
    /// `properties` to match this backup. An option that the queue does not
    /// offer is an error, so a backup is never restored by half.
    pub fn plan(
        &self,
        current: &QueueSettings,
        properties: &PrinterProps,
        scope: Scope,
    ) -> Result<QueuePlan, String> {
        let wanted: Vec<(&str, &str)> = pairs(&self.ticket);
        let mut plan = QueuePlan {
            scope,
            ticket: Vec::new(),
            properties: Vec::new(),
            for_all_users_only: Vec::new(),
        };
        for (feature, option) in queue::plan_changes(&current.features, &wanted)? {
            let now = current.selected(feature.id).unwrap_or("(missing)");
            if now != option.name {
                plan.ticket.push(QueueChange {
                    id: feature.id,
                    label: feature.label.clone(),
                    before: feature.option_label(now),
                    after: option.label.clone(),
                    option: option.name.clone(),
                });
            }
        }
        for change in printer_props::plan_changes(&pairs(&self.properties))? {
            let now = properties
                .value(change.id)
                .ok_or_else(|| format!("the queue does not offer {}", change.id))?;
            if now == change.value {
                continue;
            }
            let label = rongta_settings::def(change.id).map_or(change.id, |def| def.label);
            let change = QueueChange {
                id: change.id,
                label: label.to_string(),
                before: printer_props::value_label(now).to_string(),
                after: printer_props::value_label(change.value).to_string(),
                option: change.value.to_string(),
            };
            match scope {
                Scope::AllUsers => plan.properties.push(change),
                Scope::CurrentUser => plan.for_all_users_only.push(change),
            }
        }
        Ok(plan)
    }
}

fn pairs<'a>(settings: &'a [(&'static str, String)]) -> Vec<(&'a str, &'a str)> {
    settings.iter().map(|(id, v)| (*id, v.as_str())).collect()
}

/// One queue setting that [`restore_queue`] would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueChange {
    pub id: &'static str,
    pub label: String,
    /// The options as Windows shows them.
    pub before: String,
    pub after: String,
    /// Name of the option to write.
    pub option: String,
}

/// Changes to one queue. Show them to the user before [`restore_queue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuePlan {
    pub scope: Scope,
    pub ticket: Vec<QueueChange>,
    /// Need administrator rights and apply to every user.
    pub properties: Vec<QueueChange>,
    /// Properties that differ but are not written, because the plan is for
    /// the current user only.
    pub for_all_users_only: Vec<QueueChange>,
}

impl QueuePlan {
    /// True when there is nothing to write.
    pub fn is_empty(&self) -> bool {
        self.ticket.is_empty() && self.properties.is_empty()
    }
}

/// What the existing write functions reported. A setting in one of the
/// `not_taken` lists was refused by Windows.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueueRestore {
    pub ticket: Option<WriteReport>,
    pub properties: Option<PropsReport>,
}

/// Write the changes of `plan` to `queue`.
///
/// The printer properties go first. They need administrator rights, so
/// without those the call fails before anything has changed. When the
/// second step fails, the error says what was already written.
pub fn restore_queue(queue: &str, plan: &QueuePlan) -> Result<QueueRestore, String> {
    restore_with(
        plan,
        |wanted| printer_props::write(queue, wanted),
        |wanted| queue::write(queue, plan.scope, wanted),
    )
}

/// The changes as the write functions take them.
fn wanted(changes: &[QueueChange]) -> Vec<(&str, &str)> {
    changes.iter().map(|c| (c.id, c.option.as_str())).collect()
}

fn restore_with(
    plan: &QueuePlan,
    write_properties: impl FnOnce(&[(&str, &str)]) -> Result<PropsReport, String>,
    write_ticket: impl FnOnce(&[(&str, &str)]) -> Result<WriteReport, String>,
) -> Result<QueueRestore, String> {
    let mut done = QueueRestore::default();
    if !plan.properties.is_empty() {
        done.properties = Some(write_properties(&wanted(&plan.properties))?);
    }
    if !plan.ticket.is_empty() {
        let report = write_ticket(&wanted(&plan.ticket)).map_err(|e| {
            let refused = |id: &str| {
                let mut all = done.properties.iter().flat_map(|r| &r.not_taken);
                all.any(|(refused, ..)| refused == id)
            };
            let written: Vec<_> = plan
                .properties
                .iter()
                .filter(|change| !refused(change.id))
                .map(|change| change.label.as_str())
                .collect();
            if written.is_empty() {
                return e;
            }
            let e = e.trim_end_matches('.');
            format!("{e}. Already written: {}.", written.join(", "))
        })?;
        done.ticket = Some(report);
    }
    Ok(done)
}

// ---------------------------------------------------------------------------
// Bundle
// ---------------------------------------------------------------------------

/// What to do with the network addresses in a backup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addresses {
    /// Take them from the backup. Right for the same printer.
    Restore,
    /// Keep those of the printer. Two printers with one IP or MAC address
    /// disturb each other, so this is right for a copy.
    Keep,
}

/// A printer's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    /// Version of the program that made the backup.
    pub program: String,
    /// Port name and model of the printer it came from.
    pub printer: String,
    pub model: String,
    settings: PrinterSettings,
    /// The settings the backup has a value for. Others stay as they are.
    present: BTreeSet<&'static str>,
    pub queue: Option<QueueBackup>,
}

impl Bundle {
    /// The settings `app` shows now, including changes not saved yet.
    pub fn from_app(app: &App) -> Self {
        let printer = app.selected_printer();
        Bundle {
            program: env!("CARGO_PKG_VERSION").into(),
            printer: printer.map(|p| p.port_name.clone()).unwrap_or_default(),
            model: printer.and_then(|p| p.model.clone()).unwrap_or_default(),
            settings: app.settings.clone(),
            present: rongta_settings::SETTING_DEFS
                .iter()
                .filter(|def| !def.in_queue())
                .map(|def| def.id)
                .collect(),
            queue: None,
        }
    }

    /// The settings of a queue alone, without those of a printer.
    pub fn from_queue(queue: QueueBackup) -> Self {
        Bundle {
            program: env!("CARGO_PKG_VERSION").into(),
            printer: String::new(),
            model: String::new(),
            settings: PrinterSettings::default(),
            present: BTreeSet::new(),
            queue: Some(queue),
        }
    }

    /// The model of `printer` when the backup is from another one, whose
    /// paper can have another width.
    pub fn other_model<'a>(&self, printer: &'a UsbPrinter) -> Option<&'a str> {
        let model = printer.model.as_deref().unwrap_or_default();
        let known = !model.is_empty() && !self.model.is_empty();
        (known && !model.eq_ignore_ascii_case(&self.model)).then_some(model)
    }

    /// False for a backup that holds only queue settings.
    pub fn has_profile(&self) -> bool {
        !self.present.is_empty()
    }

    /// True when [`Bundle::to_text`] with secrets would write one.
    pub fn has_secrets(&self) -> bool {
        self.present
            .iter()
            .any(|id| rongta_settings::is_secret(id) && !self.settings.get_str(id).is_empty())
    }

    /// The backup as text. The Wi-Fi key is left out unless `with_secrets`
    /// is set, and is then readable by anyone who has the file.
    pub fn to_text(&self, with_secrets: bool) -> String {
        let mut out = format!("{FORMAT_MARKER}\n");
        let profile = if with_secrets && self.has_secrets() {
            out.push_str("; This file contains the Wi-Fi key in plain text.\n");
            self.settings.to_ini()
        } else {
            self.settings.to_ini_without_secrets()
        };
        let profile = profile
            .strip_prefix(ini::FORMAT_MARKER)
            .unwrap_or(&profile)
            .trim();
        let _ = writeln!(out, "{}\n\n[backup]", ini::FORMAT_MARKER);
        for (key, value) in [
            ("program", &self.program),
            ("printer", &self.printer),
            ("model", &self.model),
        ] {
            let _ = writeln!(out, "{key}={}", one_line(value));
        }
        out.push('\n');
        // Values the backup never had must not turn into defaults.
        for line in profile.lines() {
            let known = line.split_once('=').and_then(|(id, _)| {
                rongta_settings::def(id).map(|def| self.present.contains(def.id))
            });
            if known != Some(false) {
                out.push_str(line);
                out.push('\n');
            }
        }
        if let Some(queue) = &self.queue {
            let _ = writeln!(
                out,
                "\n[queue]\nname={}\ndriver={}\nscope={}\n\n[queue_settings]",
                one_line(&queue.name),
                one_line(&queue.driver),
                scope_name(queue.scope)
            );
            for (id, option) in queue.ticket.iter().chain(&queue.properties) {
                let _ = writeln!(out, "{id}={option}");
            }
        }
        out
    }

    /// Read a backup. Any line that is not understood is an error.
    pub fn from_text(text: &str) -> Result<Self, String> {
        if text.len() > MAX_BYTES {
            return Err("the file is too large for a backup".into());
        }
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        match text.lines().next().map(str::trim_end) {
            Some(FORMAT_MARKER) => {}
            Some(line) if line.starts_with(MARKER_START) => {
                return Err(format!(
                    "this backup was made by a newer version of Wrongta ({})",
                    line.trim_start_matches("; ")
                ));
            }
            _ => return Err("this is not a Wrongta backup".into()),
        }
        // The marker of the settings format decides how texts are read. It
        // takes the place of the first line, because a backup always has
        // this format, also when somebody removed the comment.
        let mut reader = Reader {
            profile: format!("{}\n", ini::FORMAT_MARKER),
            ..Reader::default()
        };
        for (number, line) in (1..).zip(text.lines()).skip(1) {
            reader
                .line(line.trim())
                .map_err(|e| format!("line {number}: {e}"))?;
        }
        reader.finish()
    }

    /// `current` with the values of this backup. Settings the backup does
    /// not have, such as a Wi-Fi key that was left out, keep their value.
    pub fn merged_into(&self, current: &PrinterSettings, addresses: Addresses) -> PrinterSettings {
        let mut merged = current.clone();
        for &id in &self.present {
            let address = [ConfigGroup::Ethernet, ConfigGroup::EthernetMac]
                .iter()
                .any(|group| group.ids().contains(&id));
            if address && addresses == Addresses::Keep {
                continue;
            }
            if let Some(value) = self.settings.get(id) {
                // The value was valid in `settings`, so it is valid here.
                let _ = merged.set(id, value.clone());
            }
        }
        merged
    }

    /// Put the profile into the settings that `app` shows and return what
    /// changed. Nothing is saved or sent: the user checks the values and
    /// uses [`App::save_settings`].
    pub fn load_into(&self, app: &mut App, addresses: Addresses) -> Vec<SettingChange> {
        let merged = self.merged_into(&app.settings, addresses);
        let changes = diff(&app.settings, &merged);
        if !changes.is_empty() {
            app.settings = merged;
            app.dirty = true;
        }
        changes
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::CurrentUser => "current-user",
        Scope::AllUsers => "all-users",
    }
}

/// A name from Windows or the printer as the value of a line.
fn one_line(text: &str) -> String {
    let text: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    text.trim().to_string()
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// A section of the settings profile, or the lines before the first.
    #[default]
    Profile,
    Backup,
    Queue,
    QueueSettings,
}

/// Splits a backup into its parts.
#[derive(Default)]
struct Reader {
    part: Part,
    /// The profile. Other lines are blank in it, so that the line numbers
    /// in error messages stay right.
    profile: String,
    present: BTreeSet<&'static str>,
    /// (section, key, value) of the information lines.
    texts: Vec<(Part, String, String)>,
    has_queue: bool,
    ticket: Vec<(&'static str, String)>,
    properties: Vec<(&'static str, String)>,
}

impl Reader {
    fn line(&mut self, line: &str) -> Result<(), String> {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            self.part = match name {
                "backup" => Part::Backup,
                "queue" => Part::Queue,
                "queue_settings" => Part::QueueSettings,
                _ => Part::Profile,
            };
            self.has_queue |= matches!(self.part, Part::Queue | Part::QueueSettings);
        } else if !line.is_empty() && !line.starts_with([';', '#']) {
            let (key, value) = line
                .split_once('=')
                .map(|(key, value)| (key.trim(), value.trim()))
                .ok_or("expected key=value")?;
            match self.part {
                Part::Profile => self.setting(key)?,
                Part::QueueSettings => self.queue_setting(key, value)?,
                Part::Backup | Part::Queue => self.text(key, value)?,
            }
        }
        if self.part == Part::Profile {
            self.profile.push_str(line);
        }
        self.profile.push('\n');
        Ok(())
    }

    /// Note a profile setting. Its value is checked with the whole profile.
    fn setting(&mut self, key: &str) -> Result<(), String> {
        let def = rongta_settings::def(key).ok_or_else(|| format!("unknown setting {key}"))?;
        if def.in_queue() {
            return Err(format!("{key} belongs in [queue_settings]"));
        }
        if !self.present.insert(def.id) {
            return Err(format!("{key} appears twice"));
        }
        Ok(())
    }

    fn text(&mut self, key: &str, value: &str) -> Result<(), String> {
        let known: &[&str] = match self.part {
            Part::Backup => &["program", "printer", "model"],
            _ => &["name", "driver", "scope"],
        };
        if !known.contains(&key) {
            return Err(format!("unknown entry {key}"));
        }
        if self
            .texts
            .iter()
            .any(|(part, k, _)| *part == self.part && k == key)
        {
            return Err(format!("{key} appears twice"));
        }
        self.texts.push((self.part, key.into(), one_line(value)));
        Ok(())
    }

    fn queue_setting(&mut self, key: &str, value: &str) -> Result<(), String> {
        let def = queue_defs()
            .find(|def| def.id == key)
            .ok_or_else(|| format!("{key} is not a queue setting"))?;
        // Option names of the driver. Checked again against the queue
        // before anything is written.
        let valid = (1..=128).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if !valid {
            return Err(format!("{key} has no valid option"));
        }
        let list = match def.queue_store() {
            Some(QueueStore::PrinterProperty) => {
                printer_props::plan_changes(&[(key, value)])?;
                &mut self.properties
            }
            _ => &mut self.ticket,
        };
        if list.iter().any(|(id, _)| *id == def.id) {
            return Err(format!("{key} appears twice"));
        }
        list.push((def.id, value.to_string()));
        Ok(())
    }

    fn take(&mut self, part: Part, key: &str) -> Option<String> {
        self.texts
            .iter_mut()
            .find(|(p, k, _)| *p == part && k == key)
            .map(|(_, _, value)| std::mem::take(value))
    }

    fn finish(mut self) -> Result<Bundle, String> {
        let settings = match PrinterSettings::from_ini(&self.profile) {
            // A backup may hold only queue settings.
            Err(e) if e == ini::NO_SETTINGS && self.has_queue => PrinterSettings::default(),
            settings => settings?,
        };
        let mut text = |part, key| self.take(part, key).unwrap_or_default();
        let program = text(Part::Backup, "program");
        let printer = text(Part::Backup, "printer");
        let model = text(Part::Backup, "model");
        let name = text(Part::Queue, "name");
        let driver = text(Part::Queue, "driver");
        let scope = match text(Part::Queue, "scope").as_str() {
            // Missing in a file written by hand: the safer choice.
            "" | "current-user" => Scope::CurrentUser,
            "all-users" => Scope::AllUsers,
            other => {
                return Err(format!(
                    "scope {other:?} is neither current-user nor all-users"
                ))
            }
        };
        Ok(Bundle {
            program,
            printer,
            model,
            settings,
            present: self.present,
            queue: self.has_queue.then_some(QueueBackup {
                name,
                driver,
                scope,
                ticket: self.ticket,
                properties: self.properties,
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::{QueueFeature, QueueOption};
    use crate::sim::{SimBackend, SimState};

    /// An app with the first demo printer and a few changed settings. Its
    /// folder is never written.
    fn app() -> App {
        let mut backend = SimBackend::new(SimState::Ok);
        let mut app = App::new(std::env::temp_dir().join("wrongta-backup-test-unused"));
        app.refresh(&mut backend).unwrap();
        app.select(0);
        app.settings.set_bool("paper_save_top", true).unwrap();
        app.settings.set_text("wifi_ssid", " spaces \\ ").unwrap();
        app.settings.set_text("wifi_key", "s3cret-pass").unwrap();
        app.settings.set_text("network_ip", "10.0.0.7").unwrap();
        app
    }

    fn feature(id: &'static str, options: &[(&str, &str)]) -> QueueFeature {
        QueueFeature {
            id,
            ns: "ns0000".into(),
            name: id.into(),
            label: rongta_settings::def(id).unwrap().label.into(),
            options: options
                .iter()
                .map(|(name, label)| QueueOption {
                    ns: "ns0000".into(),
                    name: name.to_string(),
                    label: label.to_string(),
                })
                .collect(),
        }
    }

    fn queue_settings(cut: &str, buzzer: &str) -> QueueSettings {
        QueueSettings {
            features: vec![
                feature(
                    "cut_mode",
                    &[("Partial", "Partial cut"), ("NoCut", "No cut")],
                ),
                feature("buzzer", &[("V0", "Off"), ("V1", "One beep")]),
            ],
            selected: vec![("cut_mode", cut.into()), ("buzzer", buzzer.into())],
            level: 9,
        }
    }

    fn props(drawer: &str) -> PrinterProps {
        PrinterProps {
            values: vec![
                ("drawer_kick", drawer.into()),
                ("panel_buttons", "V1".into()),
            ],
        }
    }

    fn queue_backup() -> QueueBackup {
        let queue = Queue {
            name: "Till = 1".into(),
            driver: "Rongta Receipt 80mm".into(),
            ..Queue::default()
        };
        QueueBackup::new(
            &queue,
            Scope::AllUsers,
            &queue_settings("Partial", "V1"),
            &props("V1"),
        )
    }

    fn bundle() -> Bundle {
        let mut bundle = Bundle::from_app(&app());
        bundle.queue = Some(queue_backup());
        bundle
    }

    #[test]
    fn a_backup_with_secrets_reads_back_unchanged() {
        let bundle = bundle();
        let text = bundle.to_text(true);
        assert!(text.starts_with(FORMAT_MARKER));
        assert!(text.contains("; This file contains the Wi-Fi key"));
        assert_eq!(Bundle::from_text(&text).unwrap(), bundle);
        // With Windows line ends and a byte order mark.
        let windows = format!("\u{feff}{}", text.replace('\n', "\r\n"));
        assert_eq!(Bundle::from_text(&windows).unwrap(), bundle);
    }

    #[test]
    fn secrets_are_left_out_unless_asked_for() {
        let bundle = bundle();
        assert!(bundle.has_secrets());
        let text = bundle.to_text(false);
        assert!(!text.contains("s3cret") && !text.contains("wifi_key"));
        let read = Bundle::from_text(&text).unwrap();
        assert!(!read.has_secrets());
        // The printer that gets the backup keeps its own key.
        let mut target = PrinterSettings::default();
        target.set_text("wifi_key", "other-key").unwrap();
        let merged = read.merged_into(&target, Addresses::Restore);
        assert_eq!(merged.get_str("wifi_key"), "other-key");
        assert_eq!(merged.get_str("wifi_ssid"), " spaces \\ ");
        // A copy of a copy does not invent an empty key either.
        assert!(!read.to_text(true).contains("wifi_key"));
    }

    #[test]
    fn a_copy_for_another_printer_keeps_its_addresses() {
        let bundle = bundle();
        let mut target = PrinterSettings::default();
        target.set_text("network_ip", "10.0.0.99").unwrap();
        let copy = bundle.merged_into(&target, Addresses::Keep);
        assert_eq!(copy.get_str("network_ip"), "10.0.0.99");
        assert!(copy.get_bool("paper_save_top"));
        let same = bundle.merged_into(&target, Addresses::Restore);
        assert_eq!(same.get_str("network_ip"), "10.0.0.7");
    }

    #[test]
    fn loading_fills_the_editor_and_saves_nothing() {
        let bundle = bundle();
        let mut target = app();
        target.settings = PrinterSettings::default();
        target.dirty = false;
        let changes = bundle.load_into(&mut target, Addresses::Restore);
        assert!(target.dirty);
        let ids: Vec<_> = changes.iter().map(|c| c.id).collect();
        assert!(ids.contains(&"paper_save_top") && ids.contains(&"network_ip"));
        assert!(!target.settings_dir.exists());
        // A second time there is nothing left to do.
        target.dirty = false;
        assert!(bundle.load_into(&mut target, Addresses::Restore).is_empty());
        assert!(!target.dirty);
    }

    #[test]
    fn broken_backups_are_refused_with_the_line() {
        let head = format!("{FORMAT_MARKER}\n");
        for (body, reason) in [
            ("[base]\nnonsense=1", "line 3: unknown setting nonsense"),
            ("[nonsense]", "line 2: unknown section [nonsense]"),
            ("[paper]\npaper_width", "line 3: expected key=value"),
            ("[communication]\nnetwork_ip=1.2.3", "line 3: network_ip"),
            (
                "[communication]\nnetwork_ip=1.2.3.4\nnetwork_ip=1.2.3.5",
                "line 4: network_ip appears twice",
            ),
            (
                "[control]\nbuzzer=1",
                "line 3: buzzer belongs in [queue_settings]",
            ),
            ("[backup]\nowner=me", "line 3: unknown entry owner"),
            ("[queue]\nname=a\nname=b", "line 4: name appears twice"),
            ("[queue]\nscope=everyone", "neither current-user"),
            (
                "[queue_settings]\nnetwork_ip=1.2.3.4",
                "line 3: network_ip is not a queue setting",
            ),
            (
                "[queue_settings]\nbuzzer=<x>",
                "line 3: buzzer has no valid option",
            ),
            (
                "[queue_settings]\nbuzzer=",
                "line 3: buzzer has no valid option",
            ),
            ("[queue_settings]\ndrawer_kick=V7", "line 3: drawer_kick"),
            (
                "[queue_settings]\nbuzzer=V0\nbuzzer=V1",
                "line 4: buzzer appears twice",
            ),
        ] {
            let err = Bundle::from_text(&format!("{head}{body}\n")).unwrap_err();
            assert!(err.contains(reason), "{body:?}: {err}");
        }
    }

    #[test]
    fn the_text_syntax_does_not_depend_on_a_comment() {
        let bundle = bundle();
        let text = bundle.to_text(true);
        let without = text.replacen(&format!("{}\n", ini::FORMAT_MARKER), "", 1);
        assert_ne!(text, without);
        assert_eq!(Bundle::from_text(&without).unwrap(), bundle);
    }

    #[test]
    fn other_files_are_not_taken_for_a_backup() {
        for text in ["", "\n", "hello", &PrinterSettings::default().to_ini()] {
            let err = Bundle::from_text(text).unwrap_err();
            assert!(err.contains("not a Wrongta backup"), "{err}");
        }
        let err = Bundle::from_text("; wrongta-backup format 2\n").unwrap_err();
        assert!(err.contains("newer version"), "{err}");
        let big = format!("{FORMAT_MARKER}\n{}", ";".repeat(MAX_BYTES));
        assert!(Bundle::from_text(&big).unwrap_err().contains("too large"));
    }

    #[test]
    fn a_backup_may_hold_only_queue_settings() {
        let head = format!("{FORMAT_MARKER}\n");
        let read = Bundle::from_text(&format!("{head}[queue_settings]\nbuzzer=V1\n")).unwrap();
        assert_eq!(read.settings, PrinterSettings::default());
        assert!(read.present.is_empty());
        assert_eq!(read.queue.unwrap().ticket.len(), 1);
        let err = Bundle::from_text(&head).unwrap_err();
        assert_eq!(err, ini::NO_SETTINGS);
    }

    #[test]
    fn queue_settings_are_saved_without_a_profile() {
        let bundle = Bundle::from_queue(queue_backup());
        assert!(!bundle.has_profile());
        let text = bundle.to_text(true);
        assert!(!text.contains("paper_width"), "{text}");
        assert_eq!(Bundle::from_text(&text).unwrap(), bundle);
        // The settings of a printer that gets the file stay as they are.
        let mut target = PrinterSettings::default();
        target.set_bool("paper_save_top", true).unwrap();
        assert_eq!(bundle.merged_into(&target, Addresses::Restore), target);
        assert!(Bundle::from_app(&app()).has_profile());
    }

    #[test]
    fn a_backup_without_a_queue_has_none() {
        let mut bundle = bundle();
        bundle.queue = None;
        let read = Bundle::from_text(&bundle.to_text(false)).unwrap();
        assert_eq!(read.queue, None);
        assert_eq!(read.model, "RP80");
        assert_eq!(read.printer, app().printers[0].port_name);
    }

    #[test]
    fn a_plan_has_only_the_differences() {
        let backup = queue_backup();
        let same = backup
            .plan(
                &queue_settings("Partial", "V1"),
                &props("V1"),
                Scope::AllUsers,
            )
            .unwrap();
        assert!(same.is_empty());
        let plan = backup
            .plan(
                &queue_settings("NoCut", "V1"),
                &props("V0"),
                Scope::AllUsers,
            )
            .unwrap();
        assert_eq!(plan.ticket.len(), 1);
        assert_eq!(plan.ticket[0].before, "No cut");
        assert_eq!(plan.ticket[0].after, "Partial cut");
        assert_eq!(plan.ticket[0].option, "Partial");
        assert_eq!(plan.properties[0].id, "drawer_kick");
        assert_eq!(plan.properties[0].after, "On");
        // One user cannot change what applies to all.
        let own = backup
            .plan(
                &queue_settings("Partial", "V1"),
                &props("V0"),
                Scope::CurrentUser,
            )
            .unwrap();
        assert!(own.is_empty());
        assert_eq!(own.for_all_users_only.len(), 1);
    }

    #[test]
    fn a_queue_that_lacks_an_option_gets_no_plan() {
        let mut backup = queue_backup();
        backup.ticket[0].1 = "Full".into();
        let current = queue_settings("Partial", "V1");
        let err = backup
            .plan(&current, &props("V1"), Scope::AllUsers)
            .unwrap_err();
        assert!(err.contains("cut_mode has no option Full"), "{err}");
        let err = queue_backup()
            .plan(&current, &PrinterProps::default(), Scope::AllUsers)
            .unwrap_err();
        assert!(err.contains("does not offer drawer_kick"), "{err}");
    }

    fn full_plan() -> QueuePlan {
        queue_backup()
            .plan(
                &queue_settings("NoCut", "V0"),
                &props("V0"),
                Scope::AllUsers,
            )
            .unwrap()
    }

    #[test]
    fn a_restore_writes_the_privileged_part_first() {
        let order = std::cell::RefCell::new(Vec::new());
        let done = restore_with(
            &full_plan(),
            |wanted| {
                assert_eq!(wanted, [("drawer_kick", "V1")]);
                order.borrow_mut().push("properties");
                Ok(PropsReport {
                    not_taken: vec![],
                    also_changed: vec![],
                    after: props("V1"),
                })
            },
            |wanted| {
                assert_eq!(wanted, [("cut_mode", "Partial"), ("buzzer", "V1")]);
                order.borrow_mut().push("ticket");
                Ok(WriteReport {
                    not_taken: vec![],
                    also_changed: vec![],
                    after: queue_settings("Partial", "V1"),
                })
            },
        )
        .unwrap();
        assert_eq!(*order.borrow(), ["properties", "ticket"]);
        assert!(done.ticket.is_some() && done.properties.is_some());

        let err = restore_with(
            &full_plan(),
            |_| Err("access denied".into()),
            |_| panic!("nothing may be written after a refusal"),
        )
        .unwrap_err();
        assert_eq!(err, "access denied");
    }

    #[test]
    fn a_restore_that_stops_halfway_says_what_was_written() {
        let err = restore_with(
            &full_plan(),
            |_| {
                Ok(PropsReport {
                    not_taken: vec![],
                    also_changed: vec![],
                    after: props("V1"),
                })
            },
            |_| Err("the spooler stopped".into()),
        )
        .unwrap_err();
        let drawer = rongta_settings::def("drawer_kick").unwrap().label;
        assert_eq!(
            err,
            format!("the spooler stopped. Already written: {drawer}.")
        );
        // Windows did not take the drawer setting and reported no error.
        let mut plan = full_plan();
        let fails = |plan: &QueuePlan| {
            restore_with(
                plan,
                |_| {
                    Ok(PropsReport {
                        not_taken: vec![("drawer_kick".into(), "V1".into(), "V0".into())],
                        also_changed: vec![],
                        after: props("V0"),
                    })
                },
                |_| Err("The spooler stopped.".into()),
            )
            .unwrap_err()
        };
        assert_eq!(fails(&plan), "The spooler stopped.");
        let mut panel = plan.properties[0].clone();
        (panel.id, panel.label) = ("panel_buttons", "Panel".into());
        plan.properties.insert(0, panel);
        assert_eq!(fails(&plan), "The spooler stopped. Already written: Panel.");
        let mut plan = full_plan();
        plan.ticket.clear();
        plan.properties.clear();
        let empty = restore_with(
            &plan,
            |_| panic!("nothing to write"),
            |_| panic!("nothing to write"),
        );
        assert_eq!(empty.unwrap(), QueueRestore::default());
    }

    #[test]
    fn differences_are_shown_in_words_and_without_secrets() {
        let before = PrinterSettings::default();
        assert!(diff(&before, &before).is_empty());
        let mut after = before.clone();
        after.set_bool("paper_save_top", true).unwrap();
        after.set_text("wifi_ssid", "Shop").unwrap();
        after.set_text("wifi_key", "s3cret-pass").unwrap();
        // Kept by the Windows queue and not by a profile.
        after.set_u32("buzzer", 1).unwrap();
        let changes = diff(&before, &after);
        let ids: Vec<_> = changes.iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 3);
        let find = |id: &str| changes.iter().find(|c| c.id == id).unwrap();
        assert_eq!(find("paper_save_top").after, "On");
        assert_eq!(find("wifi_ssid").before, "(empty)");
        let key = find("wifi_key");
        assert_eq!(
            (key.before.as_str(), key.after.as_str()),
            ("not set", "set")
        );
        let mut other = after.clone();
        other.set_text("wifi_key", "another-pass").unwrap();
        let changes = diff(&after, &other);
        assert_eq!(changes[0].after, "set to another value");
        assert!(!format!("{changes:?}").contains("pass"));
    }
}
