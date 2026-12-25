//! `status` and `query`: what the printer answers.

use rongta_escpos::StatusReport;

use crate::cli::{Cli, QueryArgs, SendOptions};
use crate::delivery::divert;
use crate::error::Outcome;
use crate::json::{object, Json};
use crate::output::{self, detail, out};
use crate::safety::{check_data, judge};
use crate::target::Target;

pub(crate) fn status(cli: &Cli, target: &Target) -> Outcome {
    let mut device = target.device(cli)?;
    let result = device.run(|app, backend| app.query_status(backend));
    output::document(object! {
        "printer" => device.app.selected_printer().map(|p| &p.port_name),
        "answers" => device.app.status_raw.map(|raw| {
            raw.iter()
                .map(|byte| byte.map(|b| format!("{b:02X}")))
                .collect::<Vec<_>>()
        }),
        "status" => result.as_ref().ok().map(status_json),
    });
    match result {
        Ok(report) => {
            out!("{}", report.summary());
            out!("{report:#?}");
            Ok(())
        }
        Err(mut failure) => {
            if let Some(raw) = device.app.status_raw {
                let answers: Vec<String> = raw
                    .iter()
                    .map(|b| b.map_or_else(|| "--".to_string(), |b| format!("{b:02X}")))
                    .collect();
                detail!("valid answers (registers 1-4): {}", answers.join(" "));
            }
            failure
                .message
                .insert_str(0, "cannot read the printer status: ");
            Err(failure)
        }
    }
}

/// The status in fields that scripts can test.
pub(crate) fn status_json(report: &StatusReport) -> Json {
    let paper_out = report.paper.paper_end || report.offline.paper_end;
    let error = report.offline.error
        || report.error.cutter_error
        || report.error.unrecoverable
        || report.error.auto_recoverable
        || report.error.recoverable;
    object! {
        "summary" => report.summary(),
        "ready" => report.printer.online && !paper_out && !report.offline.cover_open && !error,
        "online" => report.printer.online,
        "paper_out" => paper_out,
        "paper_near_end" => report.paper.near_end,
        "cover_open" => report.offline.cover_open,
        "cutter_error" => report.error.cutter_error,
        "error" => error,
        "waiting_for_recovery" => report.printer.waiting_recovery,
        "feed_button_pressed" => report.offline.feeding_by_button || report.printer.feed_button,
        "drawer_pin3_high" => report.printer.drawer_pin3_high,
    }
}

/// Send a question and print the answer.
pub(crate) fn query(cli: &Cli, target: &Target, args: &QueryArgs) -> Outcome {
    let data = rongta_app::parse_hex(&args.hex)?;
    if data.is_empty() {
        return Err("nothing to send".into());
    }
    if args.dry_run {
        let options = SendOptions {
            dry_run: true,
            ..SendOptions::default()
        };
        return divert(&options, &data, judge);
    }
    check_data(target, &data, args.yes)?;
    let mut device = target.device(cli)?;
    let wait = cli.timeout();
    let answer = device.run(|app, backend| app.query_raw(backend, &data, wait))?;
    let hex: Vec<String> = answer.iter().map(|b| format!("{b:02X}")).collect();
    let (hex, text) = (hex.join(" "), readable(&answer));
    out!("{hex}");
    out!("{text:?}");
    output::document(object! {
        "printer" => &device.app.require_printer()?.port_name,
        "bytes" => answer.len(),
        "hex" => hex,
        "text" => text,
    });
    Ok(())
}

/// The letters of an answer. Everything else is a dot.
fn readable(answer: &[u8]) -> String {
    let letter = |byte: &u8| match byte {
        b' '..=b'~' => char::from(*byte),
        _ => '.',
    };
    answer.iter().map(letter).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_app::sim::SimState;

    #[test]
    fn only_a_printer_without_a_problem_is_ready() {
        use crate::cli::parse;
        use crate::target::Accepts;

        for (state, ready) in [
            (SimState::Ok, true),
            // It still prints.
            (SimState::NearEnd, true),
            (SimState::PaperOut, false),
            (SimState::CoverOpen, false),
            (SimState::Offline, false),
            (SimState::CutterError, false),
        ] {
            let cli = parse(&["status", "--simulate", state.name()]).unwrap();
            let target = Target::from_cli(&cli, "status", Accepts::ANSWERS).unwrap();
            let mut device = target.device(&cli).unwrap();
            let report = device
                .run(|app, backend| app.query_status(backend))
                .unwrap();
            let json = status_json(&report).to_string();
            assert!(json.contains(&format!("\"ready\":{ready}")), "{state}: {json}");
        }
    }
}
