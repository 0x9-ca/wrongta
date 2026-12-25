//! `queues` and `queue-settings`.

#[cfg(windows)]
pub(crate) fn queues_command() -> Result<(), String> {
    let queues = rongta_driver::install::list_queues()?;
    if queues.is_empty() {
        println!("no Rongta print queues installed");
    }
    for queue in queues {
        println!("{queue}");
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn queues_command() -> Result<(), String> {
    Err("listing Windows print queues is only possible on Windows".into())
}

/// The `SETTING=OPTION` pairs of `queue-settings --set`, split into print
/// ticket settings and printer properties. Queue settings only, each once.
/// The printer properties (cash drawer, panel buttons) take V0 or V1 and
/// are the queue's for every user, so they need `all_users`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct QueueSets<'a> {
    ticket: Vec<(&'a str, &'a str)>,
    props: Vec<(&'a str, &'a str)>,
}

pub(crate) fn parse_queue_sets(sets: &[String], all_users: bool) -> Result<QueueSets<'_>, String> {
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

#[cfg(windows)]
pub(crate) fn queue_settings_command(queue: &str, sets: &[String], all_users: bool) -> Result<(), String> {
    use rongta_app::{printer_props, queue};
    let wanted = parse_queue_sets(sets, all_users)?;
    // Only queues of wrongta's own drivers, by exact name.
    if !rongta_driver::install::list_queues()?
        .iter()
        .any(|q| q == queue)
    {
        return Err(format!(
            "{queue} is not a Rongta print queue (see `wrongta-tool queues`)"
        ));
    }
    let scope = if all_users {
        queue::Scope::AllUsers
    } else {
        queue::Scope::CurrentUser
    };
    if wanted.ticket.is_empty() && wanted.props.is_empty() {
        print_queue_settings(&queue::read_scope(queue, scope)?, scope);
        print_printer_props(printer_props::read(queue));
        return Ok(());
    }
    let mut not_taken = 0;
    if !wanted.ticket.is_empty() {
        let report = queue::write(queue, scope, &wanted.ticket)?;
        print_queue_settings(&report.after, scope);
        print_write_notes(&report.also_changed, &report.not_taken);
        not_taken += report.not_taken.len();
    }
    if !wanted.props.is_empty() {
        let report = printer_props::write(queue, &wanted.props)?;
        print_printer_props(Ok(report.after.clone()));
        print_write_notes(&report.also_changed, &report.not_taken);
        not_taken += report.not_taken.len();
    }
    if not_taken == 0 {
        Ok(())
    } else {
        Err("some settings did not take".into())
    }
}

#[cfg(windows)]
pub(crate) fn print_write_notes(also_changed: &[(String, String, String)], not_taken: &[(String, String, String)]) {
    for (id, was, now) in also_changed {
        eprintln!("note: Windows also changed {id} from {was} to {now}");
    }
    for (id, want, got) in not_taken {
        eprintln!("warning: {id} did not take: asked {want}, the queue has {got}");
    }
}

#[cfg(windows)]
pub(crate) fn print_printer_props(props: Result<rongta_app::printer_props::PrinterProps, String>) {
    use rongta_app::printer_props::{defs, value_label};
    println!("printer properties (the queue's, for every user):");
    match props {
        Ok(props) => {
            for def in defs() {
                match props.value(def.id) {
                    Some(v) => println!("  {:<13} {}: {} ({v})", def.id, def.label, value_label(v)),
                    None => println!("  {:<13} {}: (not offered by this queue)", def.id, def.label),
                }
                println!("      options: V0=Off, V1=On (change with --all-users, elevated)");
            }
        }
        Err(e) => println!("  could not read them: {e}"),
    }
}

#[cfg(windows)]
pub(crate) fn print_queue_settings(state: &rongta_app::queue::QueueSettings, scope: rongta_app::queue::Scope) {
    println!("print ticket settings ({}):", queue_source(scope, state.level));
    for feature in &state.features {
        let selected = state.selected(feature.id).unwrap_or("(not in the ticket)");
        println!(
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
        println!("      options: {}", options.join(", "));
    }
}

/// Whose settings a `queue-settings` listing shows: the scope asked for and
/// the `GetPrinter` level the devmode came from.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn queue_source(scope: rongta_app::queue::Scope, level: u32) -> &'static str {
    use rongta_app::queue::Scope;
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

#[cfg(not(windows))]
pub(crate) fn queue_settings_command(_queue: &str, sets: &[String], all_users: bool) -> Result<(), String> {
    parse_queue_sets(sets, all_users)?;
    Err("the Windows settings of a print queue exist only on Windows".into())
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
        assert!(matches!(cli.command, Command::QueueSettings { all_users: true, .. }));
        // Without --set, --all-users shows the default for every user.
        let cli = Cli::try_parse_from(["wrongta-tool", "queue-settings", "Q", "--all-users"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::QueueSettings { all_users: true, ref set, .. } if set.is_empty()
        ));
        assert!(parse_queue_sets(&[], true).unwrap().ticket.is_empty());
    }

    #[test]
    fn queue_listing_names_its_scope() {
        use rongta_app::queue::Scope;
        assert_eq!(queue_source(Scope::CurrentUser, 9), "your own settings");
        assert!(queue_source(Scope::CurrentUser, 8).starts_with("you have no settings of your own"));
        assert!(queue_source(Scope::CurrentUser, 2).starts_with("you have no settings of your own"));
        assert_eq!(queue_source(Scope::AllUsers, 8), "the queue's default for every user");
        // A level 2 fallback is never shown as the user's own settings.
        assert!(queue_source(Scope::AllUsers, 2).contains("level 2"));
        assert!(!queue_source(Scope::AllUsers, 9).contains("your own"));
    }
}
