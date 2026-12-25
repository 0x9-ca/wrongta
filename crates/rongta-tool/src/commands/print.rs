//! `print`: receipts from a template and a file with values. `examples`:
//! templates to start with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rongta_escpos::receipt::{Data, Receipt, Template};
use rongta_escpos::Bitmap;
use rongta_image::values::{self, find, is_shortened, Record, Values};
use rongta_image::ImageOptions;

use super::layout;
use crate::ask::{consent, consent_by_option};
use crate::cli::{Cli, PrintArgs, RowRange};
use crate::delivery::{report_sent, write};
use crate::error::{Failure, Outcome};
use crate::files;
use crate::json::object;
use crate::output::{self, note, out, warning};
use crate::safety::check_data;
use crate::target::Target;

/// Largest template. The template language has the same limit.
const MAX_TEMPLATE: u64 = 1 << 20;
/// Largest file with values.
const MAX_VALUES: u64 = 4 << 20;
/// Most receipts of one run, and the most bytes they may take together. A
/// wrong file must not use up the paper of the shop.
const MAX_RECEIPTS: usize = 500;
const MAX_BYTES: usize = 64 << 20;
/// Pictures kept in memory. A table can name another one in every row.
const MAX_PICTURES: usize = 100;

/// The files of docs/examples.
const EXAMPLES: [(&str, &str); 5] = [
    (
        "receipt.txt",
        include_str!("../../../../docs/examples/receipt.txt"),
    ),
    (
        "receipt.json",
        include_str!("../../../../docs/examples/receipt.json"),
    ),
    (
        "voucher.txt",
        include_str!("../../../../docs/examples/voucher.txt"),
    ),
    (
        "vouchers.csv",
        include_str!("../../../../docs/examples/vouchers.csv"),
    ),
    (
        "queue-ticket.txt",
        include_str!("../../../../docs/examples/queue-ticket.txt"),
    ),
];

/// `examples`: the program is also given away without its documentation.
pub(crate) fn examples(folder: &str) -> Outcome {
    let path = files::new_folder(folder)?;
    for (name, text) in EXAMPLES {
        files::replace(&path.join(name), text)?;
        out!("{name}");
    }
    note!("Open the .txt files in an editor. The first lines say how to print them.");
    output::document(object! {
        "folder" => folder,
        "files" => EXAMPLES.map(|(name, _)| name).to_vec(),
    });
    Ok(())
}

pub(crate) fn print(cli: &Cli, target: &Target, args: &PrintArgs) -> Outcome {
    args.paper.check()?;
    if args.template == "-" && args.data.as_deref() == Some("-") {
        return Err(Failure::usage(
            "the template and the values cannot both come from stdin",
        ));
    }
    let name = files::source_name(&args.template);
    let template = Template::parse(&files::read_receipt_text(&args.template, MAX_TEMPLATE)?)
        .map_err(|e| format!("{name}, {e}"))?;
    let set: Values = args.set.iter().cloned().collect();
    let fields = template.fields();
    for unused in set
        .keys()
        .filter(|key| fields.iter().all(|f| f.name != **key))
    {
        warning!("the template does not use {{{unused}}}, which --set gives");
    }

    // Built before the first is printed, so that an error in the last row
    // does not end a run halfway.
    let receipts = build(args, &template, &set)?;
    let opens_drawer = receipts.iter().any(|(_, receipt)| receipt.opens_drawer);
    output::document(object! { "receipts" => receipts.len(), "opens_drawer" => opens_drawer });
    if args.paper.diverts() {
        if opens_drawer {
            warning!("printing this opens the cash drawer");
        }
        let count = receipts.len();
        let all: Vec<u8> = receipts.into_iter().flat_map(|(_, r)| r.bytes).collect();
        return layout::print(cli, target, &args.paper, &all).map_err(|failure| {
            if count > 1 && args.paper.preview.is_some() {
                failure.with_hint("Choose fewer receipts with --rows.")
            } else {
                failure
            }
        });
    }
    if opens_drawer {
        consent_by_option(
            "This opens the cash drawer. Print it? [y/N] ",
            "--allow-drawer",
            args.allow_drawer,
        )?;
    }
    if receipts.len() > 1 {
        let question = format!("Print {} receipts? [y/N] ", receipts.len());
        consent(&question, args.yes)?;
    }
    for (_, receipt) in &receipts {
        check_data(target, &receipt.bytes, false)?;
    }
    send(cli, target, &receipts)
}

/// Print one receipt after the other.
fn send(cli: &Cli, target: &Target, receipts: &[(usize, Receipt)]) -> Outcome {
    let mut device = target.device(cli)?;
    let mut bytes = 0;
    for (done, (row, receipt)) in receipts.iter().enumerate() {
        write(&mut device, &receipt.bytes).map_err(|failure| {
            output::document(object! { "printed" => done, "failed_row" => *row });
            if receipts.len() == 1 {
                return failure;
            }
            // It may be on the paper in part. Only the user can see that.
            failure.with_hint(&format!(
                "This was row {row}. {done} of {} receipts were sent before it. Look at the \
                 paper, then go on with --rows {row}-{}.",
                receipts.len(),
                receipts.last().map_or(*row, |(last, _)| *last)
            ))
        })?;
        bytes += receipt.bytes.len();
    }
    output::document(object! { "printed" => receipts.len() });
    if receipts.len() > 1 {
        note!("{} receipts", receipts.len());
    }
    report_sent(target, &device, bytes)
}

/// The receipts with the numbers of their rows, counted from 1.
fn build(args: &PrintArgs, template: &Template, set: &Values) -> Outcome<Vec<(usize, Receipt)>> {
    let (source, records) = match &args.data {
        Some(file) => {
            let name = files::source_name(file);
            let records = values::records(file, &files::read_receipt_text(file, MAX_VALUES)?)
                .map_err(|e| format!("cannot use {name}: {e}"))?;
            (name, records)
        }
        None => ("", vec![Record::default()]),
    };
    let several = records.len() > 1;
    let chosen = choose(records, args.rows)?;
    let options = args.characters.options(&args.paper);
    let mut pictures = Pictures::new(&args.template);
    let mut receipts = Vec::with_capacity(chosen.len());
    let mut bytes = 0;
    for (row, record) in chosen {
        let place = match (several, record.line) {
            (_, Some(line)) => format!("{source}, line {line}: "),
            (true, None) => format!("{source}, receipt {row}: "),
            (false, None) => String::new(),
        };
        let data = receipt_data(&record, template, set, args.allow_missing)
            .map_err(|e| format!("{place}{e}"))?;
        let receipt = template
            .render(&data, &options, &mut |name, width| {
                pictures.get(name, width)
            })
            .map_err(|e| format!("{place}{}, {e}", files::source_name(&args.template)))?;
        for warning in &receipt.warnings {
            warning!("{place}template {warning}");
        }
        bytes += receipt.bytes.len();
        if bytes > MAX_BYTES {
            return Err("the receipts are too large for one run. Choose fewer with --rows".into());
        }
        receipts.push((row, receipt));
    }
    Ok(receipts)
}

/// Choose what `template` needs from `record`. The values in `set` go before
/// those of the file. With `allow_missing` a name without a value is empty
/// instead of an error.
fn receipt_data(
    record: &Record,
    template: &Template,
    set: &Values,
    allow_missing: bool,
) -> Result<Data, String> {
    let mut data = Data::new();
    let mut missing = Vec::new();
    for list in template.lists() {
        data.list(list);
        let rows = match find(&record.lists, list) {
            Some(rows) => rows.as_slice(),
            None if allow_missing => &[],
            None => {
                missing.push(format!("the list {list}, which only a JSON file can have"));
                continue;
            }
        };
        let fields = template.fields();
        for row in rows {
            let cells = fields.iter().filter(|field| field.list == Some(list));
            data.push(
                list,
                cells.filter_map(|field| Some((field.name, find(row, field.name)?.as_str()))),
            );
        }
    }
    for field in template.fields() {
        let value = set
            .get(field.name)
            .or_else(|| find(&record.values, field.name));
        match value {
            Some(value) => {
                if record.line.is_some() && is_shortened(value) {
                    return Err(format!(
                        "{value} is a number that Excel has shortened, and the digits are \
                         lost. Format the column {} as text or as a number without decimals \
                         and save the file again",
                        field.name
                    ));
                }
                data.set(field.name, value.as_str());
            }
            None if allow_missing => {
                data.set(field.name, "");
            }
            // The rows of the list have to have it. If one does not, the
            // template says which.
            None if field.list.is_some() => {}
            None if find(&record.lists, field.name).is_some() => {
                missing.push(format!("{{{0}}}, which is a list for `@each {0}`", field.name));
            }
            None => missing.push(format!("{{{}}}", field.name)),
        }
    }
    if missing.is_empty() {
        return Ok(data);
    }
    Err(format!(
        "there is no value for {}. Add it to the --data file or give it with --set \
         NAME=VALUE. --allow-missing prints nothing in its place",
        missing.join(", ")
    ))
}

/// The records in `rows` with their numbers.
fn choose(records: Vec<Record>, rows: Option<RowRange>) -> Outcome<Vec<(usize, Record)>> {
    let count = records.len();
    let RowRange { from, to } = rows.unwrap_or(RowRange { from: 1, to: None });
    let to = to.unwrap_or(count);
    if from > count || to > count {
        return Err(format!("--rows goes beyond the last row, which is {count}").into());
    }
    let chosen = to + 1 - from;
    if chosen > MAX_RECEIPTS {
        return Err(format!(
            "these are {chosen} receipts, and at most {MAX_RECEIPTS} are printed in one run. \
             Choose some with --rows, e.g. --rows {from}-{}",
            from + MAX_RECEIPTS - 1
        )
        .into());
    }
    Ok((1..).zip(records).skip(from - 1).take(chosen).collect())
}

/// The pictures of `@image`, from the folder of the template or below it.
struct Pictures {
    /// `None` for a template from stdin.
    folder: Option<PathBuf>,
    known: BTreeMap<String, Bitmap>,
}

impl Pictures {
    fn new(template: &str) -> Self {
        let folder = (template != "-").then(|| match Path::new(template).parent() {
            Some(folder) if folder != Path::new("") => folder.to_path_buf(),
            _ => PathBuf::from("."),
        });
        Pictures {
            folder,
            known: BTreeMap::new(),
        }
    }

    fn get(&mut self, name: &str, width: u16) -> Result<Bitmap, String> {
        if let Some(picture) = self.known.get(name) {
            return Ok(picture.clone());
        }
        let folder = self
            .folder
            .as_deref()
            .ok_or("a template from stdin has no folder to take pictures from")?;
        let path = rongta_image::files::picture(folder, name)?;
        let path = path.to_str().ok_or("the path cannot be read as text")?;
        let options = ImageOptions::for_dots(width.into());
        let picture = layout::dots(path, &options).map_err(|failure| failure.message)?;
        if self.known.len() >= MAX_PICTURES {
            self.known.clear();
        }
        self.known.insert(name.into(), picture.clone());
        Ok(picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_chosen_and_limited() {
        let numbers = |count: usize, rows: Option<(usize, Option<usize>)>| {
            let rows = rows.map(|(from, to)| RowRange { from, to });
            choose(vec![Record::default(); count], rows)
                .map(|chosen| (chosen[0].0, chosen.len()))
                .map_err(|failure| failure.message)
        };
        assert_eq!(numbers(1, None), Ok((1, 1)));
        assert_eq!(numbers(500, None), Ok((1, 500)));
        assert_eq!(numbers(501, Some((2, None))), Ok((2, 500)));
        assert_eq!(numbers(9, Some((3, Some(4)))), Ok((3, 2)));
        assert!(numbers(501, None).unwrap_err().contains("--rows 1-500"));
        assert!(numbers(9, Some((10, None))).is_err());
        assert!(numbers(9, Some((3, Some(10)))).is_err());
    }

    fn values(pairs: &[(&str, &str)]) -> Values {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_receipt_gets_what_its_template_needs() {
        let template = Template::parse(
            "{shop} {valid_until}\n@each items\n{name} {shop}\n@end\n@if note\n{note}\n@end",
        )
        .unwrap();
        let mut record = Record {
            line: None,
            values: values(&[("Shop", "Bakery"), ("Valid until", "May"), ("note", "")]),
            lists: BTreeMap::from([("items".into(), vec![values(&[("Name", "Bread")])])]),
        };
        let mut wanted = Data::new();
        wanted
            .set("shop", "Cafe")
            .set("valid_until", "May")
            .set("note", "")
            .push("items", [("name", "Bread")]);
        let set = values(&[("shop", "Cafe")]);
        assert_eq!(receipt_data(&record, &template, &set, false), Ok(wanted));

        // Everything that is missing is named at once.
        let missing = receipt_data(&Record::default(), &template, &set, false).unwrap_err();
        for name in ["items", "{valid_until}", "{note}"] {
            assert!(missing.contains(name), "{missing}");
        }
        assert!(!missing.contains("{shop}"), "{missing}");
        assert!(receipt_data(&Record::default(), &template, &set, true).is_ok());

        // The number of a barcode, ruined by Excel. JSON writes it like this
        // on purpose.
        record.values.insert("note".into(), "4.00638E+12".into());
        assert!(receipt_data(&record, &template, &set, false).is_ok());
        record.line = Some(2);
        let ruined = receipt_data(&record, &template, &set, false).unwrap_err();
        assert!(ruined.contains("Excel"), "{ruined}");
    }
}
