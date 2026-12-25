//! Values for receipt templates from JSON and CSV files.
//!
//! Every [`Record`] is one receipt. A JSON object is one, a JSON array and a
//! [`Table`] hold several. Only JSON has lists for `@each`.
//!
//! The messages are parts of a sentence, without a full stop at the end.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

/// Largest file with values.
pub const MAX_FILE: u64 = 4 << 20;
/// Most receipts of one run, and the most bytes they may take together. A
/// wrong file must not use up the paper of the shop.
pub const MAX_RECEIPTS: usize = 500;
pub const MAX_RECEIPT_BYTES: usize = 64 << 20;

/// The values of a receipt or of a row in a list, by name.
pub type Values = BTreeMap<String, String>;

/// What a file has for one receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Record {
    /// Line of the file, when it is a table.
    pub line: Option<usize>,
    pub values: Values,
    pub lists: BTreeMap<String, Vec<Values>>,
}

/// Read the text of a file called `file`. The name decides what it is; for
/// stdin (`-`) the first character does.
pub fn records(file: &str, text: &str) -> Result<Vec<Record>, String> {
    let extension = Path::new(file).extension().and_then(|e| e.to_str());
    let is_json = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("json") => true,
        Some("csv" | "tsv" | "txt") => false,
        _ if file == "-" => text.trim_start().starts_with(['{', '[']),
        _ => return Err("the name has to end with .json or .csv".into()),
    };
    if is_json {
        json(text)
    } else {
        Ok(Table::parse(text)?.records())
    }
}

/// Names are compared like this, so that the heading "Valid until" is
/// `{valid_until}`.
fn plain_name(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "_")
}

/// The position of the entry for a name in a template.
fn position<'a>(entries: impl Iterator<Item = &'a str> + Clone, name: &str) -> Option<usize> {
    entries.clone().position(|entry| entry == name).or_else(|| {
        let name = plain_name(name);
        entries
            .into_iter()
            .position(|entry| plain_name(entry) == name)
    })
}

/// The entry for a name in a template, among the values or lists of a
/// [`Record`].
pub fn find<'a, T>(entries: &'a BTreeMap<String, T>, name: &str) -> Option<&'a T> {
    entries
        .values()
        .nth(position(entries.keys().map(String::as_str), name)?)
}

/// Whether `value` is a long number as Excel shortens it when it saves a
/// table: `4.00638E+12` for a barcode. The digits are lost.
pub fn is_shortened(value: &str) -> bool {
    let digits = |text: &str| text.bytes().all(|b| b.is_ascii_digit());
    value.split_once("E+").is_some_and(|(number, power)| {
        number.starts_with(|c: char| c.is_ascii_digit())
            && digits(&number.replace(['.', ','], ""))
            && !power.is_empty()
            && digits(power)
    })
}

// ---------------------------------------------------------------------------
// JSON
// ---------------------------------------------------------------------------

fn json(text: &str) -> Result<Vec<Record>, String> {
    let object = |value: &Value| match value {
        Value::Object(_) => {
            let mut record = Record::default();
            flatten("", value, &mut record.values, &mut record.lists);
            Ok(record)
        }
        _ => Err("the JSON data has to be an object, or an array of objects".to_string()),
    };
    let value: Value =
        serde_json::from_str(text).map_err(|e| format!("it is not valid JSON: {e}"))?;
    match &value {
        Value::Array(receipts) if receipts.is_empty() => Err("the JSON array is empty".into()),
        Value::Array(receipts) => receipts.iter().map(object).collect(),
        value => Ok(vec![object(value)?]),
    }
}

/// Take `value` apart. `{"shop": {"name": "x"}}` gives the value `shop.name`.
fn flatten(
    name: &str,
    value: &Value,
    values: &mut Values,
    lists: &mut BTreeMap<String, Vec<Values>>,
) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                let name = match name {
                    "" => key.clone(),
                    name => format!("{name}.{key}"),
                };
                flatten(&name, value, values, lists);
            }
        }
        Value::Array(rows) => {
            let rows = rows.iter().map(|row| {
                let mut cells = Values::new();
                // A template has no lists inside a list.
                let name = if row.is_object() { "" } else { "value" };
                flatten(name, row, &mut cells, &mut BTreeMap::new());
                cells
            });
            lists.insert(name.into(), rows.collect());
        }
        value => {
            values.insert(name.into(), scalar(value));
        }
    }
}

/// A single value as it prints. False is empty, so that `@if` asks for it.
fn scalar(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null | Value::Bool(false) => String::new(),
        // A number has the digits of the file, see Cargo.toml.
        value => value.to_string(),
    }
}

// ---------------------------------------------------------------------------
// CSV
// ---------------------------------------------------------------------------

/// The rows of a CSV file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub headings: Vec<String>,
    /// Line in the file and cells, as many as there are headings.
    pub rows: Vec<(usize, Vec<String>)>,
}

impl Table {
    /// Read a table with at least one row. The first row has the headings.
    /// The separator is a semicolon, a comma or a tab: Excel writes the one
    /// of the Windows region.
    pub fn parse(text: &str) -> Result<Table, String> {
        let text = text.replace("\r\n", "\n");
        let first = text.lines().next().unwrap_or_default();
        // Excel reads the separator from such a line.
        let named = first
            .trim_end()
            .strip_prefix("sep=")
            .and_then(|rest| rest.chars().next());
        let (text, first_line) = match named {
            Some(_) => (text.split_once('\n').map_or("", |(_, rest)| rest), 2),
            None => (text.as_str(), 1),
        };
        let separator = named.unwrap_or_else(|| separator(text));
        let mut records = split_records(text, separator, first_line)?.into_iter();
        let (_, headings) = records.next().ok_or("the file is empty")?;
        let mut seen = Vec::new();
        for heading in headings.iter().filter(|heading| !heading.is_empty()) {
            let name = plain_name(heading);
            if seen.contains(&name) {
                return Err(format!("the heading \"{heading}\" is there twice"));
            }
            seen.push(name);
        }
        let rows = records
            .map(|(line, mut cells)| {
                while cells.len() > headings.len() && cells.last().is_some_and(String::is_empty) {
                    cells.pop();
                }
                if cells.len() != headings.len() {
                    return Err(format!(
                        "line {line} has {} values, but there are {} headings. A value that \
                         contains the separator needs quotes around it",
                        cells.len(),
                        headings.len()
                    ));
                }
                Ok((line, cells))
            })
            .collect::<Result<Vec<_>, String>>()?;
        if rows.is_empty() {
            return Err("the file has only headings and no rows".into());
        }
        Ok(Table { headings, rows })
    }

    /// The column for `{name}`.
    pub fn column(&self, name: &str) -> Option<usize> {
        position(self.headings.iter().map(String::as_str), name)
    }

    /// The first value of `columns` that Excel [has shortened](is_shortened),
    /// with its line.
    pub fn shortened(&self, columns: &[usize]) -> Option<(usize, &str)> {
        self.rows.iter().find_map(|(line, cells)| {
            let mut values = columns.iter().map(|column| cells[*column].as_str());
            Some((*line, values.find(|value| is_shortened(value))?))
        })
    }

    /// One record for every row. A column without a heading has no name to
    /// ask for.
    fn records(self) -> Vec<Record> {
        let Table { headings, rows } = self;
        let record = |(line, cells): (usize, Vec<String>)| Record {
            line: Some(line),
            values: headings
                .iter()
                .cloned()
                .zip(cells)
                .filter(|(heading, _)| !heading.is_empty())
                .collect(),
            lists: BTreeMap::new(),
        };
        rows.into_iter().map(record).collect()
    }
}

/// The character that separates the headings.
fn separator(text: &str) -> char {
    let headings = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or_default();
    // The last of equals wins, so the most common one stands there.
    [',', '\t', ';']
        .into_iter()
        .max_by_key(|c| headings.matches(*c).count())
        .unwrap_or(';')
}

/// Split a table into its rows, each with the number of its first line. Empty
/// rows are left out.
fn split_records(
    text: &str,
    separator: char,
    first_line: usize,
) -> Result<Vec<(usize, Vec<String>)>, String> {
    let mut records = Vec::new();
    let mut line = first_line;
    let (mut start, mut cells, mut cell) = (line, Vec::new(), String::new());
    // The line of a quote that is still open.
    let mut quote = None;
    // A line break at the end closes the last row.
    let mut chars = text.chars().chain(['\n']).peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quote.is_some() => {
                if chars.next_if_eq(&'"').is_some() {
                    cell.push('"');
                } else {
                    quote = None;
                }
            }
            c if quote.is_some() => {
                line += usize::from(c == '\n');
                cell.push(c);
            }
            '"' if cell.trim().is_empty() => {
                cell.clear();
                quote = Some(line);
            }
            '\n' => {
                cells.push(std::mem::take(&mut cell).trim().to_string());
                let record = std::mem::take(&mut cells);
                if record.iter().any(|cell| !cell.is_empty()) {
                    records.push((start, record));
                }
                line += 1;
                start = line;
            }
            c if c == separator => cells.push(std::mem::take(&mut cell).trim().to_string()),
            c => cell.push(c),
        }
    }
    match quote {
        Some(line) => Err(format!(
            "the quote that opens in line {line} is never closed"
        )),
        None => Ok(records),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(pairs: &[(&str, &str)]) -> Values {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn json_prints_as_it_is_written() {
        let text = r#"{
            "shop": {"name": "Bakery", "open": true, "closed": false},
            "total": 3.20, "big": 12345678901234567890123, "note": null,
            "items": [{"name": "Bread", "price": 3.20, "tax": {"rate": 7}}],
            "hours": ["8-12", 14]
        }"#;
        let order = records("order.JSON", text).unwrap();
        assert_eq!(order.len(), 1);
        assert_eq!(
            order[0].values,
            values(&[
                ("shop.name", "Bakery"),
                ("shop.open", "true"),
                ("shop.closed", ""),
                ("total", "3.20"),
                ("big", "12345678901234567890123"),
                ("note", ""),
            ])
        );
        assert_eq!(
            order[0].lists["items"],
            [values(&[
                ("name", "Bread"),
                ("price", "3.20"),
                ("tax.rate", "7")
            ])]
        );
        assert_eq!(
            order[0].lists["hours"],
            [values(&[("value", "8-12")]), values(&[("value", "14")])]
        );
        // From stdin, and with several receipts.
        assert_eq!(records("-", "\n[{\"a\": 1}, {\"a\": 2}]").unwrap().len(), 2);
        for bad in ["", "3", "[]", "[1]", "{\"a\": }"] {
            assert!(records("x.json", bad).is_err(), "{bad}");
        }
        assert!(records("x.xlsx", "").unwrap_err().contains(".csv"));
    }

    #[test]
    fn tables_are_read_as_excel_writes_them() {
        for text in [
            "Name,Valid until\r\nAnna,1 May\r\n\"Li, Bo\",\"2 \"\"May\"\"\"\r\n",
            "Name;Valid until\nAnna;1 May\n;;\n\nLi, Bo;\"2 \"\"May\"\"\";\n",
            "Name\tValid until\nAnna\t1 May\nLi, Bo\t\"2 \"\"May\"\"\"",
            "sep=|\r\nName|Valid until\nAnna|1 May\n|\r\nLi, Bo|\"2 \"\"May\"\"\"",
            // A column without a heading is left out.
            "Name;Valid until;\nAnna;1 May;x\nLi, Bo;\"2 \"\"May\"\"\";\n",
        ] {
            let guests = records("guests.csv", text).unwrap();
            let rows: Vec<&Values> = guests.iter().map(|record| &record.values).collect();
            assert_eq!(
                rows,
                [
                    &values(&[("Name", "Anna"), ("Valid until", "1 May")]),
                    &values(&[("Name", "Li, Bo"), ("Valid until", "2 \"May\"")]),
                ],
                "{text}"
            );
        }
        // The separator in a value, and a line break in quotes.
        let table = Table::parse("a,b\n\"1,5\",x\n\"say \"\"hi\"\"\r\nnow\",2\n\n3,4").unwrap();
        let rows = [
            (2, ["1,5", "x"]),
            (3, ["say \"hi\"\nnow", "2"]),
            (6, ["3", "4"]),
        ];
        assert_eq!(table.rows.len(), rows.len());
        for ((line, cells), wanted) in table.rows.iter().zip(rows) {
            assert_eq!(
                (*line, &cells[..]),
                (wanted.0, &wanted.1.map(String::from)[..])
            );
        }
        let lines = records("x.csv", "sep=;\na;b\n1;\"x\ny\"\n2;z").unwrap();
        assert_eq!((lines[0].line, lines[1].line), (Some(3), Some(5)));
        for (bad, reason) in [
            ("", "is empty"),
            ("a;b\n", "no rows"),
            ("a;A\n1;2", "\"A\" is there twice"),
            (
                "a;b\n1;2\n1;2;3",
                "line 3 has 3 values, but there are 2 headings",
            ),
            ("a;b\n1", "line 2 has 1 values"),
            ("a;b\n\"1;2\n3;4", "the quote that opens in line 2"),
        ] {
            let message = Table::parse(bad).unwrap_err();
            assert!(message.contains(reason), "{message}");
            assert!(!message.ends_with('.'), "{message}");
        }
    }

    #[test]
    fn headings_need_not_be_written_like_the_names() {
        let table = Table::parse("Valid until;x;X y\n1;2;3").unwrap();
        assert_eq!(table.column("valid_until"), Some(0));
        assert_eq!(table.column("x"), Some(1));
        assert_eq!(table.column("y"), None);
        let record = &table.records()[0];
        assert_eq!(find(&record.values, "VALID_UNTIL").unwrap(), "1");
        assert_eq!(find(&record.values, "x_y").unwrap(), "3");
        assert_eq!(find(&record.values, "y"), None);
        // The name itself goes before one that only means the same.
        let both = values(&[("Total", "1"), ("total", "2")]);
        assert_eq!(find(&both, "total").unwrap(), "2");
        assert_eq!(find(&both, "TOTAL").unwrap(), "1");
    }

    #[test]
    fn numbers_that_excel_has_shortened_are_found() {
        let table = Table::parse("ean;note\n4006381333931;1E+3 x\n5,01E+12;").unwrap();
        assert_eq!(table.shortened(&[0]), Some((3, "5,01E+12")));
        assert_eq!(table.shortened(&[1]), None);
        assert!(is_shortened("4.00638E+12"));
        for whole in ["", "E+12", "4E+", "4.0E12", "SIZE+1", "4006381333931"] {
            assert!(!is_shortened(whole), "{whole}");
        }
    }
}
