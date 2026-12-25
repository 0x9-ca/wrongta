//! `decode` and `render`: printer data without a printer.

use rongta_escpos::qr_content::holds_password;

use crate::cli::{DataSource, RenderArgs};
use crate::drawing::{draw, png};
use crate::error::{Failure, Outcome};
use crate::files;
use crate::json::object;
use crate::listing::{self, Passwords};
use crate::output::{self, out};
use crate::safety::mention;

pub(crate) fn decode(source: &DataSource) -> Outcome {
    let data = read(source)?;
    listing::print(&data, Passwords::Show);
    mention(&data);
    Ok(())
}

pub(crate) fn render(args: &RenderArgs) -> Outcome {
    let form = &args.form;
    if let Some(file) = &form.output {
        if file == "-" && form.text {
            return Err(Failure::usage(
                "--text cannot be used with `--output -`: both write to stdout",
            ));
        }
        files::check_binary(file)?;
    }
    let data = read(&args.source)?;
    let page = draw(&data, args.paper.width_dots())?;
    output::document(object! {
        "width_dots" => page.bitmap().width(),
        "height_dots" => page.bitmap().height(),
        "cuts" => page.cuts().len(),
    });
    if form.text {
        output::document(object! { "text" => page.text() });
        for line in page.text().lines() {
            out!("{line}");
        }
    }
    if let Some(file) = &form.output {
        files::write_to(file, &png(&page)?, holds_password(&data))?;
    }
    Ok(())
}

fn read(source: &DataSource) -> Outcome<Vec<u8>> {
    match (&source.file, &source.hex) {
        (Some(file), _) => files::read(file, super::MAX_DATA),
        (_, Some(hex)) => Ok(rongta_app::parse_hex(hex)?),
        (None, None) => Err("give a file or --hex".into()),
    }
}
