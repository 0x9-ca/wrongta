//! Commands that talk to the printer: `status`, `test`, `init`, `cut` and
//! `send`.

use rongta_escpos::{CutMode, EscPos};

use crate::cli::Cli;
use crate::target::{device_app, send};

pub(crate) fn status(cli: &Cli) -> Result<(), String> {
    let (mut app, mut backend) = device_app(cli)?;
    match app.query_status(&mut backend) {
        Ok(report) => {
            println!("{}", report.summary());
            println!("{report:#?}");
            Ok(())
        }
        Err(e) => {
            if let Some(raw) = app.status_raw {
                let answers: Vec<String> = raw
                    .iter()
                    .map(|b| b.map_or_else(|| "--".to_string(), |b| format!("{b:02X}")))
                    .collect();
                eprintln!("valid answers (registers 1-4): {}", answers.join(" "));
            }
            Err(format!("cannot read the printer status: {e}"))
        }
    }
}

pub(crate) fn test(cli: &Cli) -> Result<(), String> {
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
    send(cli, esc.as_bytes())
}

pub(crate) fn init(cli: &Cli) -> Result<(), String> {
    let mut esc = EscPos::new();
    esc.init();
    send(cli, esc.as_bytes())
}

pub(crate) fn cut(cli: &Cli, feed: u8, mode: CutMode) -> Result<(), String> {
    let mut esc = EscPos::new();
    esc.feed(feed).cut(mode);
    send(cli, esc.as_bytes())
}

pub(crate) fn send_data(cli: &Cli, hex: Option<&str>, text: Option<&str>) -> Result<(), String> {
    let data = match (hex, text) {
        (Some(hex), _) => rongta_app::parse_hex(hex)?,
        (None, Some(text)) => text.as_bytes().to_vec(),
        (None, None) => return Err("give --hex or --text".into()),
    };
    if data.is_empty() {
        return Err("nothing to send".into());
    }
    send(cli, &data)
}
