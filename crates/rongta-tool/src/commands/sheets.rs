//! `test` and `name-slip`: pages that show what a printer does, and which one
//! it is.

use rongta_escpos::sheets::{code_page_table, name_slip as slip, Sheet};
use rongta_escpos::{Align, CutMode, EscPos};

use super::layout::print;
use crate::cli::{Cli, NameSlipArgs, TestArgs};
use crate::drawing::draw_quietly;
use crate::error::{Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, out};
use crate::target::Target;

/// Dots per centimetre at 203 dpi.
const DOTS_PER_CM: usize = 80;

pub(crate) fn test(cli: &Cli, target: &Target, args: &TestArgs) -> Outcome {
    if args.list_sheets {
        return list_sheets(args.paper.width_dots());
    }
    args.paper.check()?;
    let width = args.paper.width_dots();
    let data = match (args.sheet, args.code_page) {
        (Some(sheet), _) => sheet.build(width),
        (_, Some(number)) => code_page_table(number, width),
        (None, None) => receipt(),
    };
    print(cli, target, &args.paper, &data)
}

fn receipt() -> Vec<u8> {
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
    esc.into_bytes()
}

fn list_sheets(width_dots: u16) -> Outcome {
    let mut sheets: Vec<Json> = Vec::new();
    for sheet in Sheet::ALL {
        let page = draw_quietly(&sheet.build(width_dots), width_dots)?;
        let length = page.paper_dots().div_ceil(DOTS_PER_CM);
        out!("{:<10} {}, {length} cm of paper", sheet.id(), sheet.title());
        out!("{:<10} {}", "", sheet.help());
        sheets.push(object! {
            "name" => sheet.id(),
            "title" => sheet.title(),
            "help" => sheet.help(),
            "paper_cm" => length,
        });
    }
    output::document(object! { "sheets" => sheets });
    Ok(())
}

pub(crate) fn name_slip(cli: &Cli, target: &Target, args: &NameSlipArgs) -> Outcome {
    args.paper.check()?;
    let mut details: Vec<(&str, String)> = Vec::new();
    let known = match target {
        Target::Host(address) => Some(address.to_string()),
        Target::Queue(queue) => Some(queue.to_string()),
        Target::Usb(_) | Target::Simulated(..) if args.paper.diverts() => None,
        Target::Usb(_) | Target::Simulated(..) => {
            let printer = target.printer()?;
            details.push(("Port", printer.port_name));
            for (label, value) in [
                ("USB port", printer.usb_port),
                ("Model", printer.model),
                ("Serial number", printer.serial),
            ] {
                details.extend(value.map(|value| (label, value)));
            }
            Some(printer.id.to_string())
        }
    };
    match target {
        Target::Host(address) => details.push(("Address", address.to_string())),
        Target::Queue(queue) => details.push(("Queue", queue.to_string())),
        _ => {}
    }
    let name = args.name.clone().or(known).ok_or_else(|| {
        Failure::usage("give a --name: no printer is looked for, so its identity is not known")
    })?;
    let details: Vec<(&str, &str)> = details.iter().map(|(l, v)| (*l, v.as_str())).collect();
    print(
        cli,
        target,
        &args.paper,
        &slip(&name, &details, args.paper.width_dots()),
    )
}
