//! `queues` and `queue-settings`.

use rongta_app::backup::{self, Bundle, QueueBackup, QueueChange, QueuePlan};
use rongta_app::jobs;
use rongta_app::printer_props::{self, PrinterProps};
use rongta_app::queue::{self, QueueSettings, Scope};

use crate::cli::QueueSettingsArgs;
use crate::error::{admin_hint, Failure, Outcome};
use crate::files;
use crate::json::{object, Json};
use crate::output::{self, detail, note, out, warning};
use crate::queues::rongta_queues;

use super::settings::read_backup;

/// List the Rongta queues of this PC.
pub(crate) fn queues() -> Outcome {
    let queues = rongta_queues()?;
    if queues.is_empty() {
        out!("no Rongta print queues installed");
    }
    for queue in &queues {
        out!("{}", queue.name);
    }
    let list: Vec<Json> = queues
        .iter()
        .map(|q| object! { "name" => &q.name, "ports" => q.port_list().collect::<Vec<_>>() })
        .collect();
    output::document(object! { "queues" => list });
    Ok(())
}

/// Show or change the settings of the chosen queues. Every queue is tried,
/// also after one has failed.
pub(crate) fn queue_settings(args: &QueueSettingsArgs) -> Outcome {
    let task = Task::new(args)?;
    let queues = rongta_queues()?;
    let names = args.choice.names(&queues)?;
    let scope = scope(args.all_users);
    if let Task::Export(file) = task {
        return export(&names, scope, file);
    }
    let mut list = Vec::new();
    let mut failed = Vec::new();
    for name in &names {
        if names.len() > 1 {
            out!("queue {name:?}:");
        }
        let mut result = QueueResult::default();
        let outcome = one_queue(name, &task, scope, &mut result);
        list.push(result.json(name, outcome.as_ref().err()));
        if let Err(e) = outcome {
            failed.push(if names.len() > 1 { format!("{name:?}: {e}") } else { e });
        }
    }
    output::document(object! { "all_users" => args.all_users, "queues" => list });
    if failed.is_empty() {
        Ok(())
    } else if args.all_users && !matches!(task, Task::Show) {
        Err(admin_hint(failed.join("\n").into()))
    } else {
        Err(failed.join("\n").into())
    }
}

pub(super) fn scope(all_users: bool) -> Scope {
    if all_users {
        Scope::AllUsers
    } else {
        Scope::CurrentUser
    }
}

/// What to do with every chosen queue.
enum Task<'a> {
    Show,
    Set(QueueSets<'a>),
    Import(QueueBackup),
    Export(&'a str),
}

impl<'a> Task<'a> {
    /// Checks the whole command line, and the file, before a queue is
    /// touched.
    fn new(args: &'a QueueSettingsArgs) -> Outcome<Self> {
        if let Some(file) = &args.export {
            files::check(file)?;
            if args.choice.is_all() {
                return Err(Failure::usage(
                    "--export cannot be used with --all-queues: a file holds the settings of one \
                     queue. Nothing was done",
                ));
            }
            return Ok(Task::Export(file));
        }
        if let Some(file) = &args.import {
            return match read_backup(file)?.queue {
                Some(queue) => Ok(Task::Import(queue)),
                None => Err(format!("{file} has no queue settings. Nothing was changed").into()),
            };
        }
        if args.set.is_empty() {
            return Ok(Task::Show);
        }
        Ok(Task::Set(parse_queue_sets(&args.set, args.all_users)?))
    }
}

/// Save the settings of the only queue in `names` to a file that
/// `--import` and `restore` read.
fn export(names: &[String], scope: Scope, file: &str) -> Outcome {
    let queues = jobs::queues()?;
    let [name] = names else {
        return Err("choose one queue".into());
    };
    let queue = queues
        .iter()
        .find(|queue| queue.name == *name)
        .ok_or_else(|| format!("the print queue {name:?} was removed at this moment"))?;
    let bundle = Bundle::from_queue(QueueBackup::read(queue, scope)?);
    files::write(file, &bundle.to_text(false))?;
    output::document(object! { "file" => file, "queue" => name });
    Ok(())
}

/// What has to change in the queue `name` to match `saved`. Nothing is
/// written.
pub(super) fn read_plan(name: &str, saved: &QueueBackup, scope: Scope) -> Result<QueuePlan, String> {
    let settings = queue::read_scope(name, scope)?;
    let props = printer_props::read(name)
        .map_err(|e| format!("the printer properties could not be read: {e}"))?;
    saved.plan(&settings, &props, scope)
}

pub(super) fn print_plan(plan: &QueuePlan) {
    let written = plan.ticket.iter().chain(&plan.properties);
    for change in written {
        out!("  {:<28} {} -> {}", change.id, change.before, change.after);
    }
    for change in &plan.for_all_users_only {
        out!(
            "  {:<28} {} -> {} (only with --all-users)",
            change.id,
            change.before,
            change.after
        );
    }
    if plan.is_empty() && plan.for_all_users_only.is_empty() {
        note!("no differences");
    }
}

pub(super) fn plan_json(name: &str, plan: &QueuePlan) -> Json {
    let changes = |list: &[QueueChange]| -> Vec<Json> {
        list.iter()
            .map(|change| {
                object! {
                    "id" => change.id,
                    "label" => &change.label,
                    "before" => &change.before,
                    "after" => &change.after,
                    "option" => &change.option,
                }
            })
            .collect()
    };
    object! {
        "name" => name,
        "settings" => changes(&plan.ticket),
        "printer_properties" => changes(&plan.properties),
        "only_with_all_users" => changes(&plan.for_all_users_only),
    }
}

/// Write a plan. An error also says what was left out.
pub(super) fn apply_plan(name: &str, plan: &QueuePlan, result: &mut QueueResult) -> Result<(), String> {
    if !plan.is_empty() {
        let done = backup::restore_queue(name, plan)?;
        if let Some(report) = done.properties {
            result.wrote(report.also_changed, report.not_taken);
            result.props = Some(report.after);
        }
        if let Some(report) = done.ticket {
            result.wrote(report.also_changed, report.not_taken);
            result.ticket = Some(report.after);
        }
    }
    if !plan.for_all_users_only.is_empty() {
        let labels: Vec<&str> = plan.for_all_users_only.iter().map(|c| c.label.as_str()).collect();
        return Err(format!(
            "left out: {}. They apply to every user, so they need --all-users and administrator \
             rights",
            labels.join(", ")
        ));
    }
    result.all_taken()
}

/// What is known about one queue after a command, as far as it came.
#[derive(Default)]
pub(super) struct QueueResult {
    ticket: Option<QueueSettings>,
    props: Option<PrinterProps>,
    /// (id, before, after) of settings that Windows changed on its own.
    also_changed: Vec<Change>,
    /// (id, asked, found) of settings that Windows did not take.
    not_taken: Vec<Change>,
}

type Change = (String, String, String);

fn one_queue(
    name: &str,
    task: &Task<'_>,
    scope: Scope,
    result: &mut QueueResult,
) -> Result<(), String> {
    let wanted = match task {
        Task::Set(wanted) => wanted,
        Task::Import(saved) => {
            let plan = read_plan(name, saved, scope)?;
            print_plan(&plan);
            return apply_plan(name, &plan, result);
        }
        Task::Show | Task::Export(_) => {
            let settings = queue::read_scope(name, scope)?;
            print_queue_settings(&settings, scope);
            result.ticket = Some(settings);
            let props = printer_props::read(name)
                .map_err(|e| format!("the printer properties could not be read: {e}"))?;
            print_printer_props(&props);
            result.props = Some(props);
            return Ok(());
        }
    };
    if !wanted.props.is_empty() {
        // Read before anything is written, so that a queue without these
        // properties is not changed by half.
        let props = printer_props::read(name)?;
        if let Some((id, _)) = wanted.props.iter().find(|(id, _)| props.value(id).is_none()) {
            return Err(format!("nothing was changed: the queue does not offer {id}"));
        }
    }
    if !wanted.ticket.is_empty() {
        let report = queue::write(name, scope, &wanted.ticket)?;
        print_queue_settings(&report.after, scope);
        result.wrote(report.also_changed, report.not_taken);
        result.ticket = Some(report.after);
    }
    if !wanted.props.is_empty() {
        let report = printer_props::write(name, &wanted.props).map_err(|e| {
            if wanted.ticket.is_empty() {
                e
            } else {
                format!("the print ticket settings were saved, the printer properties were not: {e}")
            }
        })?;
        print_printer_props(&report.after);
        result.wrote(report.also_changed, report.not_taken);
        result.props = Some(report.after);
    }
    result.all_taken()
}

impl QueueResult {
    fn all_taken(&self) -> Result<(), String> {
        if self.not_taken.is_empty() {
            Ok(())
        } else {
            Err("some settings did not take".into())
        }
    }

    /// Keep and print what a write reported.
    fn wrote(&mut self, also_changed: Vec<Change>, not_taken: Vec<Change>) {
        for (id, was, now) in &also_changed {
            detail!("note: Windows also changed {id} from {was} to {now}");
        }
        for (id, want, got) in &not_taken {
            warning!("{id} did not take: asked {want}, the queue has {got}");
        }
        self.also_changed.extend(also_changed);
        self.not_taken.extend(not_taken);
    }

    fn json(&self, name: &str, error: Option<&String>) -> Json {
        let changes = |list: &[Change], before: &'static str, after: &'static str| -> Vec<Json> {
            list.iter()
                .map(|(id, a, b)| {
                    Json::Object(vec![("id", id.into()), (before, a.into()), (after, b.into())])
                })
                .collect()
        };
        object! {
            "name" => name,
            "settings" => self.ticket.as_ref().map(ticket_json),
            "printer_properties" => self.props.as_ref().map(props_json),
            "also_changed" => changes(&self.also_changed, "before", "after"),
            "not_taken" => changes(&self.not_taken, "asked", "found"),
            "error" => error,
        }
    }
}

fn ticket_json(settings: &QueueSettings) -> Vec<Json> {
    settings
        .features
        .iter()
        .map(|feature| {
            let options: Vec<Json> = feature
                .options
                .iter()
                .map(|o| object! { "option" => &o.name, "label" => &o.label })
                .collect();
            object! {
                "id" => feature.id,
                "label" => &feature.label,
                "option" => settings.selected(feature.id),
                "options" => options,
            }
        })
        .collect()
}

fn props_json(props: &PrinterProps) -> Vec<Json> {
    printer_props::defs()
        .map(|def| object! { "id" => def.id, "label" => def.label, "option" => props.value(def.id) })
        .collect()
}

/// The `SETTING=OPTION` pairs of `queue-settings --set`, split into print
/// ticket settings and printer properties. Queue settings only, each once.
/// The printer properties (cash drawer, panel buttons) take V0 or V1 and
/// are the queue's for every user, so they need `all_users`.
struct QueueSets<'a> {
    ticket: Vec<(&'a str, &'a str)>,
    props: Vec<(&'a str, &'a str)>,
}

fn parse_queue_sets(sets: &[String], all_users: bool) -> Result<QueueSets<'_>, String> {
    let mut out = QueueSets {
        ticket: Vec::new(),
        props: Vec::new(),
    };
    let mut seen: Vec<&str> = Vec::new();
    for s in sets {
        let (id, option) = s
            .split_once('=')
            .ok_or_else(|| format!("--set {s}: expected SETTING=OPTION"))?;
        let (id, option) = (id.trim(), option.trim());
        let store = rongta_settings::def(id).and_then(rongta_settings::SettingDef::queue_store);
        if option.is_empty() {
            return Err(format!("--set {s}: no option"));
        }
        if seen.contains(&id) {
            return Err(format!("--set {s}: {id} is set twice"));
        }
        seen.push(id);
        match store {
            Some(rongta_settings::QueueStore::PrintTicket) => out.ticket.push((id, option)),
            Some(rongta_settings::QueueStore::PrinterProperty) => {
                if !all_users {
                    return Err(format!(
                        "--set {s}: {id} is a printer property of the queue for every user: add --all-users and run elevated"
                    ));
                }
                rongta_app::printer_props::plan_changes(&[(id, option)])
                    .map_err(|e| format!("--set {s}: {e}"))?;
                out.props.push((id, option));
            }
            None => return Err(format!("--set {s}: {id} is not a queue setting")),
        }
    }
    Ok(out)
}

fn print_printer_props(props: &PrinterProps) {
    out!("printer properties (the queue's, for every user):");
    for def in printer_props::defs() {
        match props.value(def.id) {
            Some(v) => out!(
                "  {:<13} {}: {} ({v})",
                def.id,
                def.label,
                printer_props::value_label(v)
            ),
            None => out!("  {:<13} {}: (not offered by this queue)", def.id, def.label),
        }
        out!("      options: V0=Off, V1=On (change with --all-users, elevated)");
    }
}

fn print_queue_settings(state: &QueueSettings, scope: Scope) {
    out!("print ticket settings ({}):", queue_source(scope, state.level));
    for feature in &state.features {
        let selected = state.selected(feature.id).unwrap_or("(not in the ticket)");
        out!(
            "  {:<13} {}: {} ({})",
            feature.id,
            feature.label,
            feature.option_label(selected),
            selected
        );
        let options: Vec<String> = feature
            .options
            .iter()
            .map(|o| format!("{}={}", o.name, o.label))
            .collect();
        out!("      options: {}", options.join(", "));
    }
}

/// Whose settings a `queue-settings` listing shows: the scope asked for and
/// the `GetPrinter` level the devmode came from.
fn queue_source(scope: Scope, level: u32) -> &'static str {
    match (scope, level) {
        (Scope::CurrentUser, 9) => "your own settings",
        (Scope::CurrentUser, 8) => {
            "you have no settings of your own: the queue's default for every user"
        }
        (Scope::CurrentUser, _) => "you have no settings of your own: the queue's settings",
        (Scope::AllUsers, 8) => "the queue's default for every user",
        (Scope::AllUsers, _) => {
            "the queue's default for every user (no global default stored, GetPrinter level 2)"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command};
    use clap::Parser;

    #[test]
    fn queue_settings_accept_only_queue_settings() {
        let sets = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<String>>();
        let ok = sets(&["buzzer=V1", " cut_mode = NoCut "]);
        for all_users in [false, true] {
            let parsed = parse_queue_sets(&ok, all_users).unwrap();
            assert_eq!(parsed.ticket, vec![("buzzer", "V1"), ("cut_mode", "NoCut")]);
            assert!(parsed.props.is_empty());
        }
        // Printer properties: V0 or V1, only for every user.
        let mixed = sets(&["drawer_kick=V1", "buzzer=V0", "panel_buttons = V0"]);
        let parsed = parse_queue_sets(&mixed, true).unwrap();
        assert_eq!(parsed.ticket, vec![("buzzer", "V0")]);
        assert_eq!(parsed.props, vec![("drawer_kick", "V1"), ("panel_buttons", "V0")]);
        assert!(parse_queue_sets(&mixed, false).is_err());
        for bad in ["drawer_kick=V2", "drawer_kick=on", "panel_buttons=v1", "panel_buttons=1"] {
            assert!(parse_queue_sets(&sets(&[bad]), true).is_err(), "{bad}");
        }
        for bad in [
            "buzzer",
            "buzzer=",
            "drawer_kick=",
            "density=3",
            "no_such=1",
        ] {
            assert!(parse_queue_sets(&sets(&[bad]), true).is_err(), "{bad}");
        }
        assert!(parse_queue_sets(&sets(&["font=V0", "font=V1"]), false).is_err());
        assert!(parse_queue_sets(&sets(&["drawer_kick=V0", "drawer_kick=V1"]), true).is_err());
        let cli = Cli::try_parse_from([
            "wrongta-tool",
            "queue-settings",
            "Q",
            "--set",
            "buzzer=V1",
            "--all-users",
        ])
        .unwrap();
        assert!(matches!(&cli.command, Command::QueueSettings(args) if args.all_users));
        // Without --set, --all-users shows the default for every user.
        let cli = Cli::try_parse_from(["wrongta-tool", "queue-settings", "Q", "--all-users"]).unwrap();
        assert!(matches!(
            &cli.command,
            Command::QueueSettings(args) if args.all_users && args.set.is_empty()
        ));
        assert!(parse_queue_sets(&[], true).unwrap().ticket.is_empty());
    }

    /// Settings that are left out make the result an error, although nothing
    /// went wrong in Windows.
    #[test]
    fn a_plan_that_is_not_written_whole_is_an_error() {
        let change = QueueChange {
            id: "drawer_kick",
            label: "Cash drawer".into(),
            before: "Off".into(),
            after: "On".into(),
            option: "V1".into(),
        };
        let mut plan = QueuePlan {
            scope: Scope::CurrentUser,
            ticket: Vec::new(),
            properties: Vec::new(),
            for_all_users_only: vec![change],
        };
        let mut result = QueueResult::default();
        let error = apply_plan("Till", &plan, &mut result).unwrap_err();
        assert!(error.contains("Cash drawer") && error.contains("--all-users"), "{error}");
        let json = plan_json("Till", &plan).to_string();
        assert!(json.contains("\"only_with_all_users\":[{\"id\":\"drawer_kick\""), "{json}");

        plan.for_all_users_only.clear();
        assert_eq!(apply_plan("Till", &plan, &mut result), Ok(()));
        result.not_taken.push(("buzzer".into(), "V1".into(), "V0".into()));
        assert!(apply_plan("Till", &plan, &mut result).is_err());
    }

    #[test]
    fn queue_listing_names_its_scope() {
        assert_eq!(queue_source(Scope::CurrentUser, 9), "your own settings");
        assert!(queue_source(Scope::CurrentUser, 8).starts_with("you have no settings of your own"));
        assert!(queue_source(Scope::CurrentUser, 2).starts_with("you have no settings of your own"));
        assert_eq!(queue_source(Scope::AllUsers, 8), "the queue's default for every user");
        // A level 2 fallback is never shown as the user's own settings.
        assert!(queue_source(Scope::AllUsers, 2).contains("level 2"));
        assert!(!queue_source(Scope::AllUsers, 9).contains("your own"));
    }
}
