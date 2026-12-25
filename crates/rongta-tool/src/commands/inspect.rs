//! `decode`: printer data without a printer.

use crate::cli::DataSource;
use crate::error::Outcome;
use crate::files;
use crate::listing::{self, Passwords};
use crate::safety::mention;

pub(crate) fn decode(source: &DataSource) -> Outcome {
    let data = read(source)?;
    listing::print(&data, Passwords::Show);
    mention(&data);
    Ok(())
}

fn read(source: &DataSource) -> Outcome<Vec<u8>> {
    match (&source.file, &source.hex) {
        (Some(file), _) => files::read(file, super::MAX_DATA),
        (_, Some(hex)) => Ok(rongta_app::parse_hex(hex)?),
        (None, None) => Err("give a file or --hex".into()),
    }
}
