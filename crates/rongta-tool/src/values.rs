//! Values for receipt templates from JSON and CSV files.
//!
//! Every [`Record`] is one receipt. A JSON object is one, a JSON array and a
//! table hold several. Only JSON has lists for `@each`.

use std::collections::BTreeMap;
use std::path::Path;

use rongta_escpos::receipt::{Data, Template};
use serde_json::Value;

/// The values of a receipt or of a row in a list, by name.
pub(crate) type Values = BTreeMap<String, String>;

/// What a file has for one receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Record {
    /// Line of the file, when it is a table.
    pub(crate) line: Option<usize>,
    pub(crate) values: Values,
    pub(crate) lists: BTreeMap<String, Vec<Values>>,
}

/// Read the text of a file called `file`. The name decides what it is; for
/// stdin (`-`) the first character does.
pub(crate) fn parse(file: &str, text: &str) -> Result<Vec<Record>, String> {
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
        csv(text)
    }
}

/// Names are compared like this, so that the heading "Valid until" is
/// `{valid_until}`.
fn plain_name(name: &str) -> String {
    name.trim().to_lowercase().replace(' ', "_")
}

/// The entry for a name in a template.
fn find<'a, T>(entries: &'a BTreeMap<String, T>, name: &str) -> Option<&'a T> {
    entries.get(name).or_else(|| {
        let name = plain_name(name);
        entries
            .iter()
            .find(|(key, _)| plain_name(key) == name)
            .map(|(_, entry)| entry)
    })
}

impl Record {
    /// Choose what `template` needs. The values in `set` go before those of
    /// the file. With `allow_missing` a name without a value is empty instead
    /// of an error.
    pub(crate) fn data(
        &self,
        template: &Template,
        set: &Values,
        allow_missing: bool,
    ) -> Result<Data, String> {
        let mut data = Data::new();
        let mut missing = Vec::new();
        for list in template.lists() {
            data.list(list);
            let rows = match find(&self.lists, list) {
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
                .or_else(|| find(&self.values, field.name));
            match value {
                Some(value) => {
                    if self.line.is_some() && is_shortened(value) {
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
                None if find(&self.lists, field.name).is_some() => {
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
}

/// Excel writes a number with many digits, such as that of a barcode, as
/// `4.00638E+12`.
fn is_shortened(value: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    value
        .split_once("E+")
        .is_some_and(|(number, power)| digits(&number.replace(['.', ','], "")) && digits(power))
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

/// Read a table. The first row has the headings. The separator is a
/// semicolon, a comma or a tab: Excel writes the one of the Windows region.
fn csv(text: &str) -> Result<Vec<Record>, String> {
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
    let mut records = split_records(text, named.unwrap_or_else(|| separator(text)), first_line)?;
    if records.is_empty() {
        return Err("the file is empty".into());
    }
    let (_, headings) = records.remove(0);
    if records.is_empty() {
        return Err("the file has headings but no rows".into());
    }
    let mut seen = Vec::new();
    for heading in headings.iter().filter(|heading| !heading.is_empty()) {
        let name = plain_name(heading);
        if seen.contains(&name) {
            return Err(format!("the heading \"{heading}\" is there twice"));
        }
        seen.push(name);
    }
    records
        .into_iter()
        .map(|(line, mut cells)| {
            while cells.len() > headings.len() && cells.last().is_some_and(String::is_empty) {
                cells.pop();
            }
            if cells.len() != headings.len() {
                return Err(format!(
                    "line {line} has {} values, but there are {} headings. A value that contains \
                     the separator needs quotes around it",
                    cells.len(),
                    headings.len()
                ));
            }
            let named = headings.iter().cloned().zip(cells);
            Ok(Record {
                line: Some(line),
                values: named.filter(|(heading, _)| !heading.is_empty()).collect(),
                lists: BTreeMap::new(),
            })
        })
        .collect()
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
        let records = parse("order.JSON", text).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(
            records[0].values,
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
            records[0].lists["items"],
            [values(&[
                ("name", "Bread"),
                ("price", "3.20"),
                ("tax.rate", "7")
            ])]
        );
        assert_eq!(
            records[0].lists["hours"],
            [values(&[("value", "8-12")]), values(&[("value", "14")])]
        );
        // From stdin, and with several receipts.
        assert_eq!(parse("-", "\n[{\"a\": 1}, {\"a\": 2}]").unwrap().len(), 2);
        for bad in ["", "3", "[]", "[1]", "{\"a\": }"] {
            assert!(parse("x.json", bad).is_err(), "{bad}");
        }
        assert!(parse("x.xlsx", "").unwrap_err().contains(".csv"));
    }

    #[test]
    fn tables_are_read_as_excel_writes_them() {
        for text in [
            "Name,Valid until\r\nAnna,1 May\r\n\"Li, Bo\",\"2 \"\"May\"\"\"\r\n",
            "Name;Valid until\nAnna;1 May\n;;\n\nLi, Bo;\"2 \"\"May\"\"\";\n",
            "Name\tValid until\nAnna\t1 May\nLi, Bo\t\"2 \"\"May\"\"\"",
            "sep=|\nName|Valid until\nAnna|1 May\nLi, Bo|\"2 \"\"May\"\"\"",
        ] {
            let records = parse("guests.csv", text).unwrap();
            let rows: Vec<&Values> = records.iter().map(|record| &record.values).collect();
            assert_eq!(
                rows,
                [
                    &values(&[("Name", "Anna"), ("Valid until", "1 May")]),
                    &values(&[("Name", "Li, Bo"), ("Valid until", "2 \"May\"")]),
                ],
                "{text}"
            );
        }
        let lines = parse("x.csv", "a;b\n1;\"x\ny\"\n2;z").unwrap();
        assert_eq!((lines[0].line, lines[1].line), (Some(2), Some(4)));
        for (bad, reason) in [
            ("", "empty"),
            ("a;b\n", "no rows"),
            ("a;A\n1;2", "twice"),
            ("a;b\n1;2;3", "line 2 has 3 values"),
            ("a;b\n1;\"2", "never closed"),
        ] {
            assert!(parse("x.csv", bad).unwrap_err().contains(reason), "{bad}");
        }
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
        assert_eq!(record.data(&template, &set, false), Ok(wanted));

        // Everything that is missing is named at once.
        let missing = Record::default().data(&template, &set, false).unwrap_err();
        for name in ["items", "{valid_until}", "{note}"] {
            assert!(missing.contains(name), "{missing}");
        }
        assert!(!missing.contains("{shop}"), "{missing}");
        assert!(Record::default().data(&template, &set, true).is_ok());

        // The number of a barcode, ruined by Excel. JSON writes it like this
        // on purpose.
        record.values.insert("note".into(), "4.00638E+12".into());
        assert!(record.data(&template, &set, false).is_ok());
        record.line = Some(2);
        let ruined = record.data(&template, &set, false).unwrap_err();
        assert!(ruined.contains("Excel"), "{ruined}");
    }
}
