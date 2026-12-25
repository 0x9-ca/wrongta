//! Health of the printers for monitoring systems.
//!
//! [`evaluate`] turns the [`Facts`] that also feed the troubleshooter into
//! one [`Verdict`], so the two can never disagree. [`nagios`] and
//! [`prometheus`] write verdicts as text. Everything here is pure: reading
//! the facts, printing the text and setting the exit code is up to the
//! caller.
//!
//! A probe should leave out the status query unless the user asks for it.
//! Windows can start a document between the idle check and the query, and
//! the status request would then end up inside that document. The more
//! often a probe asks, the more likely that becomes. Without the query the
//! verdict covers the USB connection, the queue and stuck documents. For a
//! network printer the query is the only check, so without it the verdict is
//! [`Health::Unknown`].
//!
//! A document counts as stuck by its age. That is the only sign of missing
//! paper that Windows gave with an RP332: it showed the document as
//! printing and reported no fault. The age includes the time a document
//! waited behind others, so a busy printer with long documents needs a
//! higher limit ([`Limits::stuck_after`]).

use std::fmt::{self, Write};

use rongta_escpos::StatusReport;

use crate::diagnose::{self, Facts, Limits, Presence, Severity, Spooler, StatusFact};
use crate::jobs::JobState;

/// State of a printer, as monitoring systems know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Health {
    Ok,
    Warning,
    Critical,
    /// Something could not be read, so there is no reliable answer.
    Unknown,
}

impl Health {
    /// Exit code of a Nagios plugin.
    pub fn exit_code(self) -> u8 {
        match self {
            Health::Ok => 0,
            Health::Warning => 1,
            Health::Critical => 2,
            Health::Unknown => 3,
        }
    }

    /// The more serious of two states. A known problem outweighs a check
    /// that failed, which outweighs a good result.
    pub fn worst(self, other: Health) -> Health {
        let rank = |health| match health {
            Health::Ok => 0,
            Health::Unknown => 1,
            Health::Warning => 2,
            Health::Critical => 3,
        };
        if rank(other) > rank(self) {
            other
        } else {
            self
        }
    }
}

impl fmt::Display for Health {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Health::Ok => "OK",
            Health::Warning => "WARNING",
            Health::Critical => "CRITICAL",
            Health::Unknown => "UNKNOWN",
        })
    }
}

/// Why a printer is not OK.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub health: Health,
    /// Same as [`diagnose::Advice::code`].
    pub code: &'static str,
    pub text: String,
}

/// Numbers of one queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueNumbers {
    pub name: String,
    pub documents: u32,
    /// `None` when the documents could not be read.
    pub stuck: Option<u32>,
    /// Age of the oldest document that is not finished. `None` when there is
    /// none or the documents could not be read.
    pub oldest_seconds: Option<u64>,
    pub paused: bool,
    pub offline: bool,
}

/// Health of one printer with the numbers behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub printer: String,
    pub health: Health,
    /// The most serious reason first. Empty when the printer is OK.
    pub reasons: Vec<Reason>,
    /// `None` when it could not be read, and for a Windows queue. A network
    /// printer counts as connected when it accepted a connection for the
    /// status query.
    pub connected: Option<bool>,
    /// `None` when it could not be read or does not matter.
    pub spooler_running: Option<bool>,
    /// Only when the printer was asked and answered.
    pub status: Option<StatusReport>,
    pub queues: Vec<QueueNumbers>,
}

/// Judge one printer.
pub fn evaluate(facts: &Facts, limits: &Limits) -> Verdict {
    let mut reasons: Vec<Reason> = diagnose::diagnose_with(facts, limits)
        .into_iter()
        .filter_map(|advice| {
            let health = match (advice.code, advice.severity) {
                (
                    "printers-unreadable"
                    | "queues-unreadable"
                    | "documents-unreadable"
                    | "spooler-unknown",
                    _,
                )
                // Only for a network printer, about which nothing is known then.
                | ("status-not-read", Severity::Warning) => Health::Unknown,
                (_, Severity::Problem) => Health::Critical,
                (_, Severity::Warning) => Health::Warning,
                (_, Severity::Info) => return None,
            };
            Some(Reason {
                health,
                code: advice.code,
                text: advice.title,
            })
        })
        .collect();
    let health = reasons
        .iter()
        .fold(Health::Ok, |worst, reason| worst.worst(reason.health));
    // The list is sorted by severity already. Only the unreadable checks
    // have to move behind the real findings.
    reasons.sort_by_key(|reason| reason.health == Health::Unknown);
    let unreachable = reasons.iter().any(|reason| reason.code == "not-reachable");
    let queues = facts
        .queues
        .iter()
        .flatten()
        .map(|entry| {
            let paused = entry.queue.is_paused();
            let stuck = entry.jobs.as_ref().ok().map(|jobs| {
                let stuck = diagnose::stuck_documents(&entry.queue, jobs, facts.now, limits);
                u32::try_from(stuck.len()).unwrap_or(u32::MAX)
            });
            QueueNumbers {
                name: entry.queue.name.clone(),
                documents: entry.queue.jobs,
                stuck,
                // Windows can keep printed documents for years.
                oldest_seconds: entry
                    .jobs
                    .iter()
                    .flatten()
                    .filter(|job| job.state(paused) != JobState::Finished)
                    .filter_map(|job| job.age(facts.now))
                    .max()
                    .map(|age| age.as_secs()),
                paused,
                offline: entry.queue.is_offline(),
            }
        })
        .collect();
    Verdict {
        printer: facts.printer.clone(),
        health,
        reasons,
        connected: match facts.presence {
            Presence::Found if facts.network => match facts.status {
                StatusFact::Answered(_) | StatusFact::NoAnswer(_) => Some(true),
                _ => unreachable.then_some(false),
            },
            // A queue is there whether its printer is connected or not.
            _ if crate::raw_queue::queue_of_port(&facts.printer).is_some() => None,
            Presence::Found => Some(true),
            Presence::Missing => Some(false),
            Presence::Unknown(_) => None,
        },
        spooler_running: match facts.spooler {
            _ if facts.network => None,
            Spooler::Running => Some(true),
            Spooler::Stopped | Spooler::Changing => Some(false),
            Spooler::Unknown => None,
        },
        status: match facts.status {
            StatusFact::Answered(report) => Some(report),
            _ => None,
        },
        queues,
    }
}

/// The state for the exit code: the worst of all printers, and
/// [`Health::Unknown`] when there is none.
pub fn overall(verdicts: &[Verdict]) -> Health {
    verdicts
        .iter()
        .map(|verdict| verdict.health)
        .reduce(Health::worst)
        .unwrap_or(Health::Unknown)
}

// ---------------------------------------------------------------------------
// Nagios
// ---------------------------------------------------------------------------

/// Text for the first line and the long output, where `|` starts the
/// performance data and a line break ends the line.
fn nagios_text(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '|' => '/',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect()
}

fn nagios_reasons(verdict: &Verdict) -> String {
    let reasons = if verdict.reasons.is_empty() {
        "no problem found".to_string()
    } else {
        let texts: Vec<_> = verdict.reasons.iter().map(|r| r.text.as_str()).collect();
        texts.join("; ")
    };
    nagios_text(&format!("{}: {reasons}", verdict.printer))
}

/// Output of a Nagios plugin: one line with the state and the performance
/// data, and a line per printer when there are several. Use the exit code
/// of [`overall`] with it.
pub fn nagios(verdicts: &[Verdict], limits: &Limits) -> String {
    let health = overall(verdicts);
    let mut out = format!("WRONGTA {health}: ");
    match verdicts {
        [] => out.push_str("no printer was checked"),
        [one] => out.push_str(&nagios_reasons(one)),
        many => {
            let bad = many.iter().filter(|v| v.health != Health::Ok).count();
            if bad == 0 {
                let _ = write!(out, "{} printers, no problem found", many.len());
            } else {
                let _ = write!(out, "{bad} of {} printers need attention", many.len());
            }
        }
    }
    let mut data = String::new();
    for queue in verdicts.iter().flat_map(|v| &v.queues) {
        // Labels are quoted. They cannot hold `=`, and a quote is doubled.
        let name = nagios_text(&queue.name)
            .replace('=', "-")
            .replace('\'', "''");
        let limit = limits.stuck_after.as_secs();
        // "U" is Nagios' word for a value that could not be read.
        let (stuck, oldest) = match queue.stuck {
            Some(stuck) => (
                stuck.to_string(),
                format!("{}s", queue.oldest_seconds.unwrap_or(0)),
            ),
            None => ("U".into(), "U".into()),
        };
        let _ = write!(
            data,
            " 'documents {name}'={};;;0 'stuck {name}'={stuck};;0;0 'oldest {name}'={oldest};{limit};;0",
            queue.documents,
        );
    }
    if !data.is_empty() {
        out.push_str(" |");
        out.push_str(&data);
    }
    out.push('\n');
    if verdicts.len() > 1 {
        for verdict in verdicts {
            let _ = writeln!(out, "[{}] {}", verdict.health, nagios_reasons(verdict));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Prometheus
// ---------------------------------------------------------------------------

/// Labels of one sample, `{a="x",b="y"}`.
fn labels(pairs: &[(&str, &str)]) -> String {
    let list: Vec<String> = pairs
        .iter()
        .map(|(name, value)| {
            let value = value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            format!("{name}=\"{value}\"")
        })
        .collect();
    format!("{{{}}}", list.join(","))
}

/// One metric with all its samples. Without a sample it is left out.
fn family(out: &mut String, name: &str, help: &str, samples: Vec<(String, u64)>) {
    if samples.is_empty() {
        return;
    }
    let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} gauge");
    for (labels, value) in samples {
        let _ = writeln!(out, "{name}{labels} {value}");
    }
}

/// The verdicts in the Prometheus text format, for example for the textfile
/// collector of windows_exporter. `now` is the time of the check in seconds
/// since 1970 and lets an alert notice that the checks have stopped.
///
/// A value that could not be read has no sample. Write the text to a
/// temporary file and rename it, so that a scrape never sees half of it.
pub fn prometheus(verdicts: &[Verdict], now: i64) -> String {
    let mut out = String::new();
    let printers = |value: &dyn Fn(&Verdict) -> Option<u64>| -> Vec<(String, u64)> {
        verdicts
            .iter()
            .filter_map(|v| Some((labels(&[("printer", &v.printer)]), value(v)?)))
            .collect()
    };
    let status = |value: fn(&StatusReport) -> bool| {
        printers(&move |v: &Verdict| v.status.as_ref().map(|s| u64::from(value(s))))
    };
    let queues = |value: fn(&QueueNumbers) -> Option<u64>| -> Vec<(String, u64)> {
        verdicts
            .iter()
            .flat_map(|v| v.queues.iter().map(move |q| (v, q)))
            .filter_map(|(v, q)| {
                let labels = labels(&[("printer", &v.printer), ("queue", &q.name)]);
                Some((labels, value(q)?))
            })
            .collect()
    };
    family(
        &mut out,
        "wrongta_printer_health",
        "State of the printer: 0 OK, 1 warning, 2 critical, 3 unknown.",
        printers(&|v| Some(u64::from(v.health.exit_code()))),
    );
    family(
        &mut out,
        "wrongta_printer_connected",
        "1 when the printer was found.",
        printers(&|v| v.connected.map(u64::from)),
    );
    family(
        &mut out,
        "wrongta_printer_online",
        "1 when the printer reports that it is online.",
        status(|s| s.printer.online),
    );
    family(
        &mut out,
        "wrongta_printer_paper_out",
        "1 when the printer reports that it is out of paper.",
        status(|s| s.paper.paper_end || s.offline.paper_end),
    );
    family(
        &mut out,
        "wrongta_printer_paper_near_end",
        "1 when the printer reports that the roll is almost empty.",
        status(|s| s.paper.near_end),
    );
    family(
        &mut out,
        "wrongta_printer_cover_open",
        "1 when the printer reports an open cover.",
        status(|s| s.offline.cover_open),
    );
    family(
        &mut out,
        "wrongta_printer_error",
        "1 when the printer reports an error.",
        status(|s| {
            s.offline.error
                || s.error.cutter_error
                || s.error.unrecoverable
                || s.error.auto_recoverable
                || s.error.recoverable
        }),
    );
    family(
        &mut out,
        "wrongta_queue_documents",
        "Documents in the Windows print queue.",
        queues(|q| Some(q.documents.into())),
    );
    family(
        &mut out,
        "wrongta_queue_stuck_documents",
        "Documents that should have been printed long ago.",
        queues(|q| q.stuck.map(u64::from)),
    );
    family(
        &mut out,
        "wrongta_queue_oldest_document_age_seconds",
        "Age of the oldest document that is not finished.",
        queues(|q| q.oldest_seconds),
    );
    family(
        &mut out,
        "wrongta_queue_paused",
        "1 when printing is paused for the queue.",
        queues(|q| Some(q.paused.into())),
    );
    family(
        &mut out,
        "wrongta_queue_offline",
        "1 when the queue is set to work offline.",
        queues(|q| Some(q.offline.into())),
    );
    let spooler = verdicts.iter().find_map(|v| v.spooler_running);
    family(
        &mut out,
        "wrongta_spooler_running",
        "1 when the Windows Print Spooler runs.",
        spooler
            .map(|running| (String::new(), u64::from(running)))
            .into_iter()
            .collect(),
    );
    family(
        &mut out,
        "wrongta_check_timestamp_seconds",
        "Time of this check in seconds since 1970.",
        vec![(String::new(), u64::try_from(now).unwrap_or(0))],
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::{healthy, online, with_documents, QueueFacts};
    use crate::jobs::{Queue, PAPEROUT, PRINTED, PRINTING, RETAINED};
    use std::time::Duration;

    fn verdict(facts: &Facts) -> Verdict {
        evaluate(facts, &Limits::default())
    }

    fn codes(verdict: &Verdict) -> Vec<&'static str> {
        verdict.reasons.iter().map(|r| r.code).collect()
    }

    fn with_status(change: impl FnOnce(&mut StatusReport)) -> Facts {
        let mut report = online();
        change(&mut report);
        let mut facts = healthy();
        facts.status = StatusFact::Answered(report);
        facts
    }

    #[test]
    fn states_have_nagios_exit_codes() {
        let all = [
            Health::Ok,
            Health::Warning,
            Health::Critical,
            Health::Unknown,
        ];
        assert_eq!(all.map(Health::exit_code), [0, 1, 2, 3]);
        for health in all {
            assert_eq!(health.worst(Health::Ok), health);
            assert_eq!(Health::Ok.worst(health), health);
            assert_eq!(Health::Critical.worst(health), Health::Critical);
        }
        assert_eq!(Health::Unknown.worst(Health::Warning), Health::Warning);
    }

    #[test]
    fn a_healthy_printer_is_ok_with_or_without_a_status_query() {
        let mut facts = healthy();
        assert_eq!(verdict(&facts).health, Health::Ok);
        facts.status = StatusFact::NotAsked;
        // Notes for the user are not alerts.
        facts.default_printer = Some("Office".into());
        facts.serial_conflict = true;
        let verdict = verdict(&facts);
        assert_eq!(verdict.health, Health::Ok);
        assert!(verdict.reasons.is_empty());
        assert_eq!(verdict.status, None);
    }

    #[test]
    fn printer_reports_map_to_warning_or_critical() {
        let near = verdict(&with_status(|s| s.paper.near_end = true));
        assert_eq!(
            (near.health, codes(&near)),
            (Health::Warning, vec!["paper-near-end"])
        );
        for change in [
            (|s| s.paper.paper_end = true) as fn(&mut StatusReport),
            |s| s.offline.cover_open = true,
            |s| s.error.cutter_error = true,
            |s| s.printer.online = false,
        ] {
            assert_eq!(verdict(&with_status(change)).health, Health::Critical);
        }
    }

    #[test]
    fn a_printer_that_is_gone_is_critical() {
        let mut facts = healthy();
        facts.presence = Presence::Missing;
        facts.status = StatusFact::NotAsked;
        let gone = verdict(&facts);
        assert_eq!(
            (gone.health, gone.connected),
            (Health::Critical, Some(false))
        );
        facts.presence = Presence::Unknown("access denied".into());
        let unread = verdict(&facts);
        assert_eq!((unread.health, unread.connected), (Health::Unknown, None));
    }

    #[test]
    fn a_stuck_document_is_found_by_its_age() {
        let mut facts = healthy();
        // Paper out as measured: printing, no fault, and no query possible.
        with_documents(&mut facts, &[(PRINTING, 150), (0, 140)]);
        facts.status = StatusFact::Refused("USB001 is busy".into());
        let stuck = verdict(&facts);
        assert_eq!(
            (stuck.health, codes(&stuck)),
            (Health::Critical, vec!["document-stuck"])
        );
        let queue = &stuck.queues[0];
        assert_eq!(
            (queue.documents, queue.stuck, queue.oldest_seconds),
            (2, Some(1), Some(150))
        );
        let patient = Limits {
            stuck_after: Duration::from_secs(600),
        };
        let busy = evaluate(&facts, &patient);
        assert_eq!((busy.health, busy.queues[0].stuck), (Health::Ok, Some(0)));
    }

    #[test]
    fn checks_that_could_not_run_are_unknown_unless_something_is_known_to_be_wrong() {
        let mut facts = healthy();
        facts.queues = Err("The RPC server is unavailable.".into());
        assert_eq!(verdict(&facts).health, Health::Unknown);
        facts.spooler = Spooler::Stopped;
        assert_eq!(verdict(&facts).health, Health::Critical);
        let mut facts = with_status(|s| s.paper.near_end = true);
        facts.queues.as_mut().unwrap()[0].jobs = Err("access denied".into());
        let mixed = verdict(&facts);
        assert_eq!(mixed.health, Health::Warning);
        assert_eq!(codes(&mixed), ["paper-near-end", "documents-unreadable"]);
    }

    #[test]
    fn documents_that_could_not_be_read_have_no_numbers() {
        let mut facts = healthy();
        with_documents(&mut facts, &[(PRINTING, 900)]);
        facts.queues.as_mut().unwrap()[0].jobs = Err("access denied".into());
        let unread = [verdict(&facts)];
        assert_eq!(unread[0].health, Health::Unknown);
        let text = prometheus(&unread, 0);
        assert!(text.contains("wrongta_queue_documents{"));
        assert!(!text.contains("wrongta_queue_stuck_documents"), "{text}");
        assert!(!text.contains("wrongta_queue_oldest"), "{text}");
        let text = nagios(&unread, &Limits::default());
        assert!(
            text.ends_with("'documents Till'=1;;;0 'stuck Till'=U;;0;0 'oldest Till'=U;120;;0\n")
        );
    }

    #[test]
    fn printed_documents_that_windows_keeps_do_not_age() {
        let mut facts = healthy();
        with_documents(&mut facts, &[(PRINTED | RETAINED, 90_000), (PRINTING, 30)]);
        let kept = verdict(&facts);
        assert_eq!(kept.health, Health::Ok);
        assert_eq!(kept.queues[0].oldest_seconds, Some(30));
    }

    #[test]
    fn nagios_output_for_one_printer() {
        let mut facts = healthy();
        let limits = Limits::default();
        assert_eq!(
            nagios(&[verdict(&facts)], &limits),
            "WRONGTA OK: RongtaUSB PORT:SN-DEMO0001: no problem found | \
             'documents Till'=0;;;0 'stuck Till'=0;;0;0 'oldest Till'=0s;120;;0\n"
        );
        with_documents(&mut facts, &[(PRINTING, 180), (RETAINED, 170)]);
        assert_eq!(
            nagios(&[verdict(&facts)], &limits),
            "WRONGTA CRITICAL: RongtaUSB PORT:SN-DEMO0001: Document 1 in Till may be stuck; \
             Document 2 stays in Till | \
             'documents Till'=2;;;0 'stuck Till'=1;;0;0 'oldest Till'=180s;120;;0\n"
        );
    }

    #[test]
    fn nagios_output_for_several_printers_and_none() {
        let limits = Limits::default();
        let good = verdict(&healthy());
        let mut facts = with_status(|s| s.paper.near_end = true);
        facts.printer = "second".into();
        facts.queues = Ok(vec![]);
        let bad = verdict(&facts);
        let text = nagios(&[good.clone(), bad.clone()], &limits);
        let lines: Vec<_> = text.lines().collect();
        assert!(lines[0].starts_with("WRONGTA CRITICAL: 1 of 2 printers need attention | "));
        assert_eq!(
            lines[1],
            "[OK] RongtaUSB PORT:SN-DEMO0001: no problem found"
        );
        assert!(lines[2].starts_with("[CRITICAL] second: The printer is not set up in Windows; "));
        assert!(nagios(&[good.clone(), good], &limits).starts_with("WRONGTA OK: 2 printers"));
        assert_eq!(
            nagios(&[], &limits),
            "WRONGTA UNKNOWN: no printer was checked\n"
        );
        assert_eq!(overall(&[]), Health::Unknown);
    }

    #[test]
    fn names_cannot_break_the_nagios_format() {
        let mut facts = healthy();
        facts.printer = "a|b\nc".into();
        facts.queues.as_mut().unwrap()[0].queue.name = "Bob's | x=1\n".into();
        let text = nagios(&[verdict(&facts)], &Limits::default());
        assert_eq!(text.matches('|').count(), 1);
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("'documents Bob''s / x-1 '=0"), "{text}");
    }

    #[test]
    fn prometheus_output_groups_the_samples_of_each_metric() {
        let mut first = healthy();
        with_documents(&mut first, &[(PAPEROUT, 200)]);
        first.queues.as_mut().unwrap().push(QueueFacts {
            queue: Queue {
                name: r#"Back "2" C:\x"#.into(),
                ..Queue::default()
            },
            jobs: Ok(Vec::new()),
        });
        let mut second = healthy();
        second.printer = "second".into();
        second.status = StatusFact::NotAsked;
        let text = prometheus(&[verdict(&first), verdict(&second)], 1_700_000_000);

        let mut seen = Vec::new();
        let mut current = "";
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("# HELP ") {
                current = rest.split(' ').next().unwrap();
                assert!(!seen.contains(&current), "{current} appears twice");
                seen.push(current);
            } else if line.starts_with("# TYPE ") {
                assert_eq!(line, format!("# TYPE {current} gauge"));
            } else {
                assert!(line.starts_with(current), "{line}");
                let value = line.rsplit(' ').next().unwrap();
                assert!(value.parse::<u64>().is_ok(), "{line}");
            }
        }
        for line in [
            "wrongta_printer_health{printer=\"RongtaUSB PORT:SN-DEMO0001\"} 2",
            "wrongta_printer_health{printer=\"second\"} 0",
            "wrongta_printer_online{printer=\"RongtaUSB PORT:SN-DEMO0001\"} 1",
            "wrongta_queue_stuck_documents{printer=\"RongtaUSB PORT:SN-DEMO0001\",queue=\"Till\"} 1",
            "wrongta_queue_oldest_document_age_seconds{printer=\"RongtaUSB PORT:SN-DEMO0001\",queue=\"Till\"} 200",
            r#"wrongta_queue_documents{printer="RongtaUSB PORT:SN-DEMO0001",queue="Back \"2\" C:\\x"} 0"#,
            "wrongta_spooler_running 1",
            "wrongta_check_timestamp_seconds 1700000000",
        ] {
            assert!(text.lines().any(|l| l == line), "{line}\nin\n{text}");
        }
        // The second printer was not asked, and an empty queue has no age.
        assert!(!text.contains("wrongta_printer_online{printer=\"second\"}"));
        assert_eq!(
            text.matches("wrongta_queue_oldest_document_age_seconds{")
                .count(),
            1
        );
        assert!(text.ends_with('\n'));
    }

    #[test]
    fn a_network_printer_is_judged_by_its_answer() {
        let mut facts = healthy();
        facts.network = true;
        facts.queues = Ok(Vec::new());
        facts.spooler = Spooler::Unknown;
        assert_eq!(verdict(&facts).health, Health::Ok);
        assert_eq!(verdict(&facts).connected, Some(true));
        facts.status = StatusFact::Refused("no route".into());
        let gone = verdict(&facts);
        assert_eq!(gone.health, Health::Critical);
        assert_eq!(gone.connected, Some(false));
        assert_eq!(gone.spooler_running, None);
        facts.status = StatusFact::NoAnswer("timed out".into());
        assert_eq!(verdict(&facts).connected, Some(true));
        // Nothing was checked, so nothing is known to be good.
        facts.status = StatusFact::NotAsked;
        let unasked = verdict(&facts);
        assert_eq!((unasked.health, unasked.connected), (Health::Unknown, None));
        let busy = format!("tcp:192.0.2.1:9100 {}.", crate::net::BUSY);
        facts.status = StatusFact::Refused(busy);
        let busy = verdict(&facts);
        assert_eq!((busy.health, busy.connected), (Health::Warning, None));
    }
}
