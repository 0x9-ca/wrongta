//! The last step of every command that sends data: send it, or do what
//! `--dry-run` and `--output` ask for instead.

use rongta_app::sim::{demo_printers, Sim, SimBackend, SimState};
use rongta_app::{default_settings_dir, App, Backend};
use rongta_escpos::qr_content::holds_password;

use crate::cli::{Cli, SendOptions};
use crate::error::Outcome;
use crate::files;
use crate::json::object;
use crate::listing::{self, Passwords};
use crate::output::{self, note};
use crate::safety::{check_data, judge};
use crate::target::{Device, Target};

/// Check `data` and send it to the chosen printer. `yes` confirms data that
/// changes the printer.
pub(crate) fn deliver(
    cli: &Cli,
    target: &Target,
    options: &SendOptions,
    data: &[u8],
    yes: bool,
) -> Outcome {
    options.check()?;
    if options.diverts() {
        return divert(options, data, judge);
    }
    check_data(target, data, yes)?;
    let mut device = target.device(cli)?;
    write(&mut device, data)?;
    report_sent(target, &device, data.len())
}

/// List `data` or write it to a file. `check` runs before the file is written:
/// what would be refused must not end up in a file that looks usable.
///
/// A command that comes here must not have opened a printer.
pub(crate) fn divert(
    options: &SendOptions,
    data: &[u8],
    check: impl FnOnce(&[u8]) -> Outcome,
) -> Outcome {
    if options.dry_run {
        listing::print(data, Passwords::Hide);
    } else {
        output::document(object! { "bytes" => data.len() });
    }
    check(data)?;
    if let Some(file) = &options.output {
        files::write_to(file, data, holds_password(data))?;
    }
    output::document(object! { "bytes_sent" => 0u8 });
    // `-` leaves stdout to the bytes.
    if options.output.as_deref() != Some("-") {
        note!("{} bytes, nothing was sent", data.len());
    }
    Ok(())
}

/// The bytes that `operation` sends to a printer. It runs with a made-up one,
/// so that a command without a printer writes exactly what it would send.
pub(crate) fn record(
    operation: impl FnOnce(&mut App, &mut dyn Backend) -> Result<(), String>,
) -> Outcome<Vec<u8>> {
    let printers: Vec<_> = demo_printers().into_iter().take(1).collect();
    let sim = Sim::new(SimState::Ok);
    let mut app = App::new(default_settings_dir());
    app.printers = printers.clone();
    app.selected = Some(0);
    let port = app.require_printer()?.port_name.clone();
    operation(&mut app, &mut SimBackend::with(printers, sim.clone()))?;
    Ok(sim.written(&port))
}

/// Send `data`, which was checked, in one piece.
pub(crate) fn write(device: &mut Device, data: &[u8]) -> Outcome {
    device.run(|app, backend| {
        if holds_password(data) {
            app.write_private(backend, data)
        } else {
            app.write(backend, data)
        }
    })
}

/// Say what is known after `bytes` bytes were sent. A printer on USB took them,
/// which needs no words.
pub(crate) fn report_sent(target: &Target, device: &Device, bytes: usize) -> Outcome {
    let printer = &device.app.require_printer()?.port_name;
    output::document(object! { "printer" => printer, "bytes_sent" => bytes });
    if target.is_simulated() {
        note!("simulated: {bytes} bytes for {printer}, nothing was printed");
    }
    if let Some(queue) = rongta_app::raw_queue::queue_name(device.app.require_printer()?) {
        note!(
            "Windows has taken the document for the queue {queue}. `wrongta-tool jobs` shows \
             whether it prints"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::select::Selector;

    /// The log can end up in a support report.
    #[test]
    fn a_password_is_sent_but_not_logged() {
        let cli = crate::cli::parse(&["init", "--simulate", "ok"]).unwrap();
        let target = Target::Simulated(SimState::Ok, Selector::Any);
        for (data, logged) in [
            (&b"Hello\n"[..], true),
            (b"WIFI:T:WPA;S:Cafe;P:espresso;;", false),
        ] {
            let mut device = target.device(&cli).unwrap();
            write(&mut device, data).unwrap();
            let bytes = rongta_app::hex_text(data);
            let found = device.app.log.iter().any(|e| e.message.contains(&bytes));
            assert_eq!(found, logged, "{:?}", device.app.log);
        }
    }
}
