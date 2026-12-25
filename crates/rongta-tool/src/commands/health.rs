//! `check`, `doctor` and `support-report`: is everything all right, and if
//! not, why?

use std::path::Path;
use std::time::Duration;

use rongta_app::diagnose::{
    self, Advice, Facts, Fix, Limits, Presence, QueueFacts, Severity, Spooler, StatusFact,
};
use rongta_app::monitor::{self, Health, Verdict};
use rongta_app::sim::demo_printers;
use rongta_app::{default_settings_dir, jobs, report, App};
use rongta_usb::UsbPrinter;

use super::device::status_json;
use crate::cli::{CheckArgs, CheckFormat, Cli};
use crate::error::{Failure, Kind, Outcome};
use crate::files;
use crate::json::{object, Json};
use crate::output::{self, detail, note, out, warning};
use crate::select::{self, Selector};
use crate::target::Target;

// ---------------------------------------------------------------------------
// Facts
// ---------------------------------------------------------------------------

/// Read the facts about every printer a command is about: the chosen one, or
/// all that are connected. `ask` also asks each printer for its status. A
/// printer that is not there is a finding, not an error.
fn read_facts(cli: &Cli, target: &Target, ask: bool) -> Outcome<Vec<Facts>> {
    let mut backend = target.backend()?;
    let printers = match backend.printers() {
        Ok(printers) => printers,
        Err(reason) => return Ok(vec![missing_facts(target, Presence::Unknown(reason))]),
    };
    let chosen = if target.selector().is_explicit() {
        match target.choose(&printers) {
            Ok(index) => vec![index],
            Err(failure) if select::is_missing(&printers, target.selector()) => {
                detail!("{failure}");
                Vec::new()
            }
            // Which printer the question is about has to be cleared first.
            Err(failure) => return Err(failure),
        }
    } else {
        (0..printers.len()).collect()
    };
    if chosen.is_empty() {
        return Ok(vec![missing_facts(target, Presence::Missing)]);
    }
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    app.printers = printers;
    Ok(chosen
        .into_iter()
        .map(|index| {
            // Set directly: the saved settings are not needed here.
            app.selected = Some(index);
            let status = if ask || !matches!(target, Target::Usb(_)) {
                diagnose::read_status(&mut app, backend.as_mut())
            } else {
                StatusFact::NotAsked
            };
            let printer = &app.printers[index];
            if target.is_simulated() {
                simulated_facts(printer, status)
            } else {
                diagnose::gather(printer, status)
            }
        })
        .collect())
}

/// The facts when the printer of `target`, or any printer, was not found.
fn missing_facts(target: &Target, presence: Presence) -> Facts {
    let name = match target.selector() {
        Selector::Any => "Rongta printer",
        Selector::Port(name) | Selector::Id(name) => name,
    };
    if target.is_simulated() {
        return Facts {
            printer: name.into(),
            presence,
            queues: Ok(Vec::new()),
            ..simulated_facts(&demo_printers()[0], StatusFact::NotAsked)
        };
    }
    let blocked = target.not_allowed();
    Facts {
        presence,
        blocked_usb_ids: blocked.iter().map(|p| (p.vid, p.pid)).collect(),
        ..diagnose::gather_missing(name)
    }
}

/// The facts of a simulated printer: a PC on which everything else is fine.
/// Those of this PC say nothing about it.
fn simulated_facts(printer: &UsbPrinter, status: StatusFact) -> Facts {
    let port = "USB001".to_string();
    Facts {
        printer: printer.port_name.clone(),
        presence: Presence::Found,
        network: false,
        usb_port: Some(port.clone()),
        serial_conflict: false,
        blocked_usb_ids: Vec::new(),
        spooler: Spooler::Running,
        queues: Ok(vec![QueueFacts {
            queue: jobs::Queue {
                name: "Simulated queue".into(),
                driver: "Rongta Receipt 80mm".into(),
                ports: vec![port],
                ..jobs::Queue::default()
            },
            jobs: Ok(Vec::new()),
        }]),
        default_printer: None,
        status,
        elevated: None,
        now: jobs::now(),
    }
}

// ---------------------------------------------------------------------------
// check
// ---------------------------------------------------------------------------

/// Check the printers for a monitoring system. The exit status is the one
/// these systems expect, so every failure of the check itself is "unknown".
pub(crate) fn check(cli: &Cli, name: &str, args: &CheckArgs) -> Outcome<u8> {
    let unknown = |failure: Failure| Failure::new(Kind::CheckFailed, failure.message);
    let target = Target::from_cli(cli, name, cli.command.accepts()).map_err(unknown)?;
    let format = check_format(cli.json, args).map_err(unknown)?;
    let limits = Limits {
        stuck_after: Duration::from_secs(args.stuck_after),
    };
    loop {
        let verdicts: Vec<Verdict> = read_facts(cli, &target, args.query)
            .map_err(unknown)?
            .iter()
            .map(|facts| monitor::evaluate(facts, &limits))
            .collect();
        let health = monitor::overall(&verdicts);
        if let Err(failure) = report_check(args, format, &verdicts, health, &limits) {
            // Another program may be reading the file. The next round tries
            // again.
            if args.watch.is_none() {
                return Err(unknown(failure));
            }
            detail!("warning: {failure}");
        }
        match args.watch {
            Some(seconds) if output::has_reader() => {
                std::thread::sleep(Duration::from_secs(seconds));
            }
            _ => return Ok(health.exit_code()),
        }
    }
}

fn check_format(json: bool, args: &CheckArgs) -> Outcome<CheckFormat> {
    let format = match args.format {
        Some(CheckFormat::Nagios | CheckFormat::Prometheus) if json => {
            return Err(Failure::usage(
                "--json cannot be used together with another --format",
            ))
        }
        Some(format) => format,
        None if json => CheckFormat::Json,
        None => CheckFormat::Nagios,
    };
    if format == CheckFormat::Json && args.output.is_some() {
        return Err(Failure::usage(
            "--output cannot be used with JSON. Redirect the output instead",
        ));
    }
    Ok(format)
}

fn report_check(
    args: &CheckArgs,
    format: CheckFormat,
    verdicts: &[Verdict],
    health: Health,
    limits: &Limits,
) -> Outcome {
    let text = match format {
        CheckFormat::Json => {
            let fields = object! {
                "health" => health.to_string(),
                "exit_status" => health.exit_code(),
                "checked_at" => jobs::now(),
                "printers" => verdicts.iter().map(verdict_json).collect::<Vec<_>>(),
            };
            if args.watch.is_some() {
                output::json_line(&fields);
            } else {
                output::document(fields);
            }
            return Ok(());
        }
        CheckFormat::Nagios => monitor::nagios(verdicts, limits),
        CheckFormat::Prometheus => monitor::prometheus(verdicts, jobs::now()),
    };
    match &args.output {
        Some(path) => files::replace(Path::new(path), &text)?,
        None => output::raw(text.as_bytes()),
    }
    Ok(())
}

fn verdict_json(verdict: &Verdict) -> Json {
    let reasons: Vec<Json> = verdict
        .reasons
        .iter()
        .map(|r| object! { "health" => r.health.to_string(), "code" => r.code, "text" => &r.text })
        .collect();
    let queues: Vec<Json> = verdict
        .queues
        .iter()
        .map(|q| {
            object! {
                "name" => &q.name,
                "documents" => q.documents,
                "stuck_documents" => q.stuck,
                "oldest_document_seconds" => q.oldest_seconds,
                "paused" => q.paused,
                "offline" => q.offline,
            }
        })
        .collect();
    object! {
        "printer" => &verdict.printer,
        "health" => verdict.health.to_string(),
        "reasons" => reasons,
        "connected" => verdict.connected,
        "spooler_running" => verdict.spooler_running,
        "status" => verdict.status.as_ref().map(status_json),
        "queues" => queues,
    }
}

// ---------------------------------------------------------------------------
// doctor
// ---------------------------------------------------------------------------

/// Explain in plain words what keeps the printers from printing.
pub(crate) fn doctor(cli: &Cli, target: &Target) -> Outcome {
    if let Some(notice) = rongta_app::elevate::run_account()
        .ok()
        .and_then(|a| a.notice())
    {
        warning!("{notice}");
    }
    let mut list = Vec::new();
    let all = read_facts(cli, target, true)?;
    for facts in &all {
        let which = choice(target, facts, all.len() > 1);
        out!("{}", facts.printer);
        let findings = diagnose::diagnose(facts);
        for advice in &findings {
            print_advice(advice, &which);
        }
        list.push(object! {
            "printer" => &facts.printer,
            "findings" => findings.iter().map(|advice| advice_json(advice, &which)).collect::<Vec<_>>(),
        });
    }
    output::document(object! { "printers" => list });
    Ok(())
}

fn severity(advice: &Advice) -> &'static str {
    match advice.severity {
        Severity::Problem => "problem",
        Severity::Warning => "warning",
        Severity::Info => "note",
    }
}

fn print_advice(advice: &Advice, which: &str) {
    out!("  {}: {}", severity(advice), advice.title);
    for text in [&advice.explanation, &advice.action] {
        if !text.is_empty() {
            out!("    {text}");
        }
    }
    if let Some(command) = advice.fix.as_ref().and_then(|fix| fix_command(fix, which)) {
        out!("    Command: {command}");
    }
}

fn advice_json(advice: &Advice, which: &str) -> Json {
    object! {
        "severity" => severity(advice),
        "code" => advice.code,
        "title" => &advice.title,
        "explanation" => &advice.explanation,
        "action" => &advice.action,
        "command" => advice.fix.as_ref().and_then(|fix| fix_command(fix, which)),
        "needs_administrator" => advice.fix.as_ref().is_some_and(Fix::needs_admin),
    }
}

/// The option that chooses the printer of `facts` again, with a space in
/// front. Empty when a command finds the printer without it.
fn choice(target: &Target, facts: &Facts, several: bool) -> String {
    let port = || format!(" --port \"{}\"", facts.printer);
    let several = several || target.selector().is_explicit();
    match target {
        Target::Host(address) => format!(" --host {address}"),
        Target::Simulated(state, _) => {
            let port = several.then(port).unwrap_or_default();
            format!("{port} --simulate {}", state.name())
        }
        _ if several => port(),
        _ => String::new(),
    }
}

/// The command that does what a button of the GUI offers. `which` chooses
/// the printer.
fn fix_command(fix: &Fix, which: &str) -> Option<String> {
    let job = |action: &str, queue: &str, id: u32| {
        Some(format!("wrongta-tool jobs {action} {id} \"{queue}\""))
    };
    match fix {
        // Running the same command again is no news.
        Fix::Refresh => None,
        Fix::QueryStatus => Some(format!("wrongta-tool status{which}")),
        Fix::AllowUsbId(vid, pid) => Some(format!(
            "wrongta-tool usb-ids add {}",
            rongta_usb::usb_ids::format_usb_id((*vid, *pid))
        )),
        Fix::AddQueue => Some("wrongta-tool install".into()),
        Fix::CancelJob { queue, id } => job("cancel", queue, *id),
        Fix::ResumeJob { queue, id } => job("resume", queue, *id),
        Fix::PrintTestPage => Some(format!("wrongta-tool test{which}")),
    }
}

// ---------------------------------------------------------------------------
// support-report
// ---------------------------------------------------------------------------

/// Print or save a report without private data.
pub(crate) fn support_report(cli: &Cli, target: &Target, file: Option<&str>) -> Outcome {
    file.map_or(Ok(()), files::check)?;
    let mut app = App::new(default_settings_dir());
    app.timeout = cli.timeout();
    let mut backend = target.backend()?;
    let mut notes = Vec::new();
    if let Err(e) = app.refresh(backend.as_mut()) {
        if target.selector().is_explicit() {
            return Err(e.into());
        }
        notes.push(e);
    }
    if target.selector().is_explicit() {
        let index = target.choose(&app.printers)?;
        app.select(index);
    }
    if app.selected_printer().is_some() {
        // The report says why when there is no answer.
        if let Err(e) = app.query_status(backend.as_mut()) {
            notes.push(format!("The printer status could not be read: {e}"));
        }
    }
    notes.extend(target.not_allowed().iter().map(|p| p.hint()));
    notes.extend(app.load_warnings.iter().cloned());
    let mut inputs = report::Inputs::collect(&app);
    inputs.driver_files = installed_drivers();
    inputs.sections.push(("Notes".into(), notes));
    let text = report::build(&inputs);
    match file {
        Some(path) => {
            files::write(path, &text)?;
            note!("Please read the report before you share it");
            output::document(object! { "file" => path });
        }
        None => {
            out!("{}", text.trim_end());
            output::document(object! { "report" => text });
        }
    }
    Ok(())
}

/// One line per installed Rongta driver, and what differs in it.
fn installed_drivers() -> Vec<String> {
    #[cfg(windows)]
    match rongta_driver::install::installed_rongta_drivers() {
        Ok(drivers) => drivers
            .iter()
            .flat_map(|driver| {
                let differences = driver.review.differences().iter();
                std::iter::once(format!("{}: {}", driver.name, driver.review.summary()))
                    .chain(differences.map(|d| format!("  {}", d.text)))
            })
            .collect(),
        Err(e) => vec![format!("could not be read: {e}")],
    }
    #[cfg(not(windows))]
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::parse;

    #[test]
    fn a_fix_names_a_command_that_exists() {
        let queue = "Till 1".to_string();
        for fix in [
            Fix::Refresh,
            Fix::QueryStatus,
            Fix::AllowUsbId(0x0FE6, 0x8800),
            Fix::AddQueue,
            Fix::CancelJob {
                queue: queue.clone(),
                id: 7,
            },
            Fix::ResumeJob { queue, id: 7 },
            Fix::PrintTestPage,
        ] {
            let Some(command) = fix_command(&fix, " --port \"RongtaUSB PORT:SN-1\"") else {
                continue;
            };
            let words: Vec<&str> = command
                .split('"')
                .enumerate()
                .flat_map(|(i, part)| match i % 2 {
                    0 => part.split_whitespace().collect(),
                    _ => vec![part],
                })
                .collect();
            assert_eq!(words[0], "wrongta-tool");
            assert!(parse(&words[1..]).is_ok(), "{command}");
        }
    }

    #[test]
    fn a_healthy_simulated_printer_gives_no_alarm() {
        let printer = &demo_printers()[0];
        let facts = simulated_facts(printer, StatusFact::NotAsked);
        let verdict = monitor::evaluate(&facts, &Limits::default());
        assert_eq!(verdict.health, Health::Ok, "{verdict:?}");
    }
}
