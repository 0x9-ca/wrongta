//! Commands that talk to the printer: `status`, `test`, `init`, `cut` and
//! `send`.

use rongta_escpos::{CutMode, EscPos, StatusReport};

use crate::cli::Cli;
use crate::error::Outcome;
use crate::json::{object, Json};
use crate::output::{self, detail, note, out};
use crate::safety::check_data;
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

pub(crate) fn test(cli: &Cli, target: &Target) -> Outcome {
    let mut esc = EscPos::new();
    esc.init()
        .align(rongta_escpos::Align::Center)
        .bold(true)
        .size(2, 2)
        .line("RONGTA")
        .size(1, 1)
        .bold(false)
        .line("Printer test")
        .line("========================")
        .align(rongta_escpos::Align::Left)
        .line("1234567890 ABCDEFGHIJ")
        .line("ESC/POS test page")
        .feed(2)
        .cut(CutMode::Partial);
    send(cli, target, esc.as_bytes())
}

pub(crate) fn init(cli: &Cli, target: &Target) -> Outcome {
    let mut esc = EscPos::new();
    esc.init();
    send(cli, target, esc.as_bytes())
}

pub(crate) fn cut(cli: &Cli, target: &Target, feed: u8, mode: CutMode) -> Outcome {
    let mut esc = EscPos::new();
    esc.feed(feed).cut(mode);
    send(cli, target, esc.as_bytes())
}

pub(crate) fn send_raw(
    cli: &Cli,
    target: &Target,
    hex: Option<&str>,
    text: Option<&str>,
    yes: bool,
) -> Outcome {
    let data = match (hex, text) {
        (Some(hex), _) => rongta_app::parse_hex(hex)?,
        (None, Some(text)) => text.as_bytes().to_vec(),
        (None, None) => return Err("give --hex or --text".into()),
    };
    if data.is_empty() {
        return Err("nothing to send".into());
    }
    check_data(&data, yes)?;
    send(cli, target, &data)
}

/// Send `data` to the chosen printer. Data from the user has to pass
/// [`check_data`] first.
pub(crate) fn send(cli: &Cli, target: &Target, data: &[u8]) -> Outcome {
    let mut device = target.device(cli)?;
    let printer = device.app.require_printer()?.port_name.clone();
    device.run(|app, backend| app.write(backend, data))?;
    output::document(object! { "printer" => &printer, "bytes_sent" => data.len() });
    if target.is_simulated() {
        note!("simulated: {} bytes for {printer}, nothing was printed", data.len());
    }
    Ok(())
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
