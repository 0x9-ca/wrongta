//! `print`: receipts from a template and a file with values. `examples`:
//! templates to start with.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rongta_escpos::receipt::{Receipt, Template};
use rongta_escpos::Bitmap;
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
use crate::values::{self, Record, Values};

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
    let template = Template::parse(&files::read_text(&args.template, MAX_TEMPLATE)?)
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
            let records = values::parse(file, &files::read_text(file, MAX_VALUES)?)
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
        let data = record
            .data(template, set, args.allow_missing)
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

/// The pictures of `@image`. Their names can come from the values, so only
/// files in the folder of the template or below it are opened.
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
        let path = path_below(folder, name)?;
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

/// The file `name` in `folder` or below it.
fn path_below(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let outside = || "only pictures in the folder of the template or below it are printed";
    let path = Path::new(name);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    // A colon names a drive or a hidden stream of a file on Windows.
    if name.is_empty() || !plain || name.contains(':') {
        return Err(outside().into());
    }
    let resolve = |path: &Path| {
        path.canonicalize()
            .map_err(|e| format!("cannot open {}: {e}", path.display()))
    };
    // A link inside the folder can lead out of it.
    let file = folder.join(path);
    if !resolve(&file)?.starts_with(resolve(folder)?) {
        return Err(outside().into());
    }
    // Not the resolved path: Windows writes it as `\\?\C:\...`, which nobody
    // knows from a message.
    Ok(file)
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

    #[test]
    fn pictures_stay_below_the_folder_of_the_template() {
        let dir =
            std::env::temp_dir().join(format!("wrongta-tool-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder = dir.join("templates");
        std::fs::create_dir_all(folder.join("logos")).unwrap();
        for file in ["secret.png", "templates/logo.png", "templates/logos/a.png"] {
            std::fs::write(dir.join(file), "x").unwrap();
        }
        assert_eq!(path_below(&folder, "logo.png"), Ok(folder.join("logo.png")));
        assert!(path_below(&folder, "logos/a.png").is_ok());
        let absolute = dir.join("secret.png");
        for name in [
            "",
            "..",
            "../secret.png",
            "logos/../../secret.png",
            absolute.to_str().unwrap(),
            "C:secret.png",
            "logo.png:stream",
        ] {
            let error = path_below(&folder, name).unwrap_err();
            assert!(
                error.contains("only pictures in the folder"),
                "{name}: {error}"
            );
        }
        assert!(path_below(&folder, "none.png")
            .unwrap_err()
            .contains("none.png"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&absolute, folder.join("link.png")).unwrap();
            assert!(path_below(&folder, "link.png").is_err());
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
