//! `test`, `init`, `cut`, `feed`, `drawer`, `beep` and `send`: single commands
//! and prepared data.

use rongta_escpos::{Align, CutMode, EscPos};

use crate::cli::{BeepArgs, Cli, CutArgs, DrawerArgs, FeedArgs, SendArgs, SendOptions};
use crate::delivery::deliver;
use crate::error::Outcome;
use crate::files;
use crate::target::Target;

/// Dots per millimetre at 203 dpi.
const DOTS_PER_MM: u16 = 8;

pub(crate) fn test(cli: &Cli, target: &Target, options: &SendOptions) -> Outcome {
    let mut esc = EscPos::new();
    esc.init()
        .align(Align::Center)
        .bold(true)
        .size(2, 2)
        .line("RONGTA")
        .size(1, 1)
        .bold(false)
        .line("Printer test")
        .line("========================")
        .align(Align::Left)
        .line("1234567890 ABCDEFGHIJ")
        .line("ESC/POS test page")
        .feed(2)
        .cut(CutMode::Partial);
    deliver(cli, target, options, esc.as_bytes(), false)
}

pub(crate) fn init(cli: &Cli, target: &Target, options: &SendOptions) -> Outcome {
    let mut esc = EscPos::new();
    esc.init();
    deliver(cli, target, options, esc.as_bytes(), false)
}

pub(crate) fn cut(cli: &Cli, target: &Target, args: &CutArgs) -> Outcome {
    let mut esc = EscPos::new();
    esc.feed(args.feed).cut(args.mode.into());
    deliver(cli, target, &args.options, esc.as_bytes(), false)
}

pub(crate) fn feed(cli: &Cli, target: &Target, args: &FeedArgs) -> Outcome {
    let mut esc = EscPos::new();
    match args.mm {
        None => {
            esc.feed(args.lines);
        }
        Some(mm) => {
            // One command feeds at most 255 dots.
            let mut left = mm * DOTS_PER_MM;
            while left > 0 {
                let step = u8::try_from(left).unwrap_or(u8::MAX);
                esc.feed_dots(step);
                left -= u16::from(step);
            }
        }
    }
    deliver(cli, target, &args.options, esc.as_bytes(), false)
}

pub(crate) fn drawer(cli: &Cli, target: &Target, args: &DrawerArgs) -> Outcome {
    let mut esc = EscPos::new();
    // The times of the driver's cash drawer setting. No ESC @, so the modes of
    // the printer stay as they are.
    esc.drawer_pulse(args.pin.into(), 50, 510)
        .map_err(|e| e.to_string())?;
    deliver(cli, target, &args.options, esc.as_bytes(), false)
}

pub(crate) fn beep(cli: &Cli, target: &Target, args: &BeepArgs) -> Outcome {
    let mut esc = EscPos::new();
    esc.beep(args.times, args.length)
        .map_err(|e| e.to_string())?;
    deliver(cli, target, &args.options, esc.as_bytes(), false)
}

pub(crate) fn send(cli: &Cli, target: &Target, args: &SendArgs) -> Outcome {
    // Reading stdin can take long, and a wrong option is known before.
    args.options.check()?;
    let payload = &args.payload;
    let data = match (&payload.hex, &payload.text, &payload.file) {
        (Some(hex), ..) => rongta_app::parse_hex(hex)?,
        (_, Some(text), _) => text.as_bytes().to_vec(),
        (.., Some(file)) => files::read(file, super::MAX_DATA)?,
        (None, None, None) => return Err("give --hex, --text or --file".into()),
    };
    if data.is_empty() {
        return Err("nothing to send".into());
    }
    deliver(cli, target, &args.options, &data, args.yes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::DrawerPin;

    /// The GUI, templates and the driver open the drawer with this command.
    #[test]
    fn the_drawer_gets_the_pulse_of_the_driver() {
        let settings = rongta_settings::PrinterSettings::default();
        let driver = rongta_settings::escpos_command("drawer_kick", 1, &settings).unwrap();
        let mut esc = EscPos::new();
        esc.drawer_pulse(DrawerPin::Pin2, 50, 510).unwrap();
        assert_eq!(esc.as_bytes(), driver);
    }
}
