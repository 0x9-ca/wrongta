//! `print`: receipts from templates and values.

mod common;

use std::path::Path;

use common::{Printer, Tool, Untouched};

fn example(name: &str) -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples");
    folder.join(name).to_str().unwrap().to_string()
}

fn write(tool: &Tool, name: &str, text: &str) -> String {
    let file = tool.file(name);
    std::fs::write(&file, text).unwrap();
    file.to_str().unwrap().to_string()
}

/// How often `part` is in `data`.
fn count(data: &[u8], part: &[u8]) -> usize {
    data.windows(part.len())
        .filter(|window| *window == part)
        .count()
}

#[test]
fn every_example_prints() {
    let tool = Tool::new();
    let printer = Printer::new();
    let host = printer.host();
    let picture = tool.file("page.png");
    let (receipt, data) = (example("receipt.txt"), example("receipt.json"));
    let (voucher, table) = (example("voucher.txt"), example("vouchers.csv"));
    let ticket = example("queue-ticket.txt");
    let mut used = Vec::new();
    for (args, receipts) in [
        (vec![&receipt[..], "--data", &data], 1),
        (
            vec![&voucher, "--data", &table, "--set", "shop=Corner Bakery"],
            3,
        ),
        (
            vec![&ticket, "--set", "shop=Corner Bakery", "--set", "number=42"],
            1,
        ),
    ] {
        used.extend([args[0].to_string(), args[2].to_string()]);
        for paper in ["80", "58"] {
            let args = [&["print", "--paper", paper], &args[..]].concat();
            tool.ok(&[&args[..], &["--preview", picture.to_str().unwrap()]].concat());
            assert!(std::fs::read(&picture).unwrap().starts_with(b"\x89PNG"));
            // Each receipt is a document of its own and ends with a cut.
            let written = tool.bytes(&[&args[..], &["--output", "-"]].concat());
            assert_eq!(count(&written, b"\x1dVB\0"), receipts, "{args:?}");
            let run = tool.run(&[&args[..], &["--yes", "--host", &host]].concat());
            assert_eq!(run.code, 0, "{run:?}");
            // Accents and all: nothing is reported.
            assert_eq!(run.err, "", "{args:?}");
            let documents: Vec<u8> = (0..receipts).flat_map(|_| printer.document()).collect();
            assert_eq!(documents, written, "{args:?}");
        }
    }
    assert!(printer.is_done());
    // No example is left out here, or in the program.
    let folder = tool.file("examples");
    tool.ok(&["examples", folder.to_str().unwrap()]);
    let written = std::fs::read_dir(&folder).unwrap().count();
    let entries: Vec<_> = std::fs::read_dir(example("")).unwrap().collect();
    assert_eq!(entries.len(), written);
    for entry in entries {
        let entry = entry.unwrap();
        let path = entry.path().to_str().unwrap().replace('\\', "/");
        let used = used.iter().any(|file| file.replace('\\', "/") == path);
        assert!(used, "{path} is not tested");
        let copy = std::fs::read(folder.join(entry.file_name())).unwrap();
        assert_eq!(copy, std::fs::read(entry.path()).unwrap(), "{path}");
    }
    tool.fails(&["examples", folder.to_str().unwrap()], 1, "not empty");
}

#[test]
fn values_come_from_a_file_stdin_or_the_command_line() {
    let tool = Tool::new();
    let template = write(
        &tool,
        "t.txt",
        "{name}: {price}\n@each items\n- {value}\n@end\n",
    );
    let json = r#"{"name": "Bread", "price": 3.20, "items": [1, "two"]}"#;
    let file = write(&tool, "v.json", json);
    let shown = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    let print = ["print", &template, "--output", "-"];
    let text = shown(tool.bytes(&[&print[..], &["--data", &file]].concat()));
    assert!(text.contains("Bread: 3.20\n- 1\n- two\n"), "{text:?}");
    // The command line goes first.
    let set = ["--data", &file, "--set", "name=Cake = good"];
    let text = shown(tool.bytes(&[&print[..], &set].concat()));
    assert!(text.contains("Cake = good: 3.20\n"), "{text:?}");

    let out = tool.file("out.bin");
    let args = [
        "print",
        &template,
        "--data",
        "-",
        "--output",
        out.to_str().unwrap(),
    ];
    let run = tool.run_with(&args, json.as_bytes());
    assert_eq!(run.code, 0, "{run:?}");
    assert!(shown(std::fs::read(&out).unwrap()).contains("- two\n"));
    let args = [
        "print",
        "-",
        "--set",
        "a=1",
        "--output",
        out.to_str().unwrap(),
    ];
    assert_eq!(tool.run_with(&args, b"a is {a}\n").code, 0);
    assert!(shown(std::fs::read(&out).unwrap()).contains("a is 1\n"));

    tool.fails(&["print", "-", "--data", "-", "--dry-run"], 2, "stdin");
    let missing = tool.fails(&["print", &template, "--dry-run"], 1, "the list items");
    assert!(missing.err.contains("{price}"), "{missing:?}");
    tool.ok(&["print", &template, "--allow-missing", "--dry-run"]);
    let list = write(&tool, "list.json", r#"{"name": "x", "price": [1], "items": []}"#);
    let args = ["print", &template, "--data", &list, "--dry-run"];
    tool.fails(&args, 1, "{price}, which is a list");
    let run = tool.run(&[
        "print",
        &template,
        "--allow-missing",
        "--set",
        "nam=x",
        "--dry-run",
    ]);
    assert!(run.err.contains("does not use {nam}"), "{run:?}");
    // A value is text, whatever it looks like.
    let args = [
        "print",
        &template,
        "--data",
        &file,
        "--set",
        "name=@drawer {x}",
        "--output",
        "-",
    ];
    let text = shown(tool.bytes(&args));
    assert!(text.contains("@drawer {x}: 3.20\n"), "{text:?}");
}

#[test]
fn a_table_in_the_windows_code_page_is_read_with_a_warning() {
    let tool = Tool::new();
    let template = write(&tool, "t.txt", "{name}\n@cut\n");
    let table = tool.file("t.csv");
    std::fs::write(&table, b"Name;Price\r\nM\xFCller;5 \x80\r\n").unwrap();
    let args = ["print", &template, "--data", table.to_str().unwrap(), "--dry-run"];
    let run = tool.run(&args);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("t.csv is not UTF-8 text"), "{run:?}");
    // The u with two dots on page PC437.
    assert!(run.out.contains("\\x81ller"), "{run:?}");
}

#[test]
fn an_error_in_the_last_row_prints_nothing() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let template = write(&tool, "t.txt", "@barcode ean13 {code}\n@cut\n");
    for (last, reason) in [
        ("4006381333932", "line 4: "),
        ("4.00638E+12", "Excel has shortened"),
        ("\u{65e5}", "line 4: "),
    ] {
        let rows = format!("code\n4006381333931\n4006381333931\n{last}\n");
        let table = write(&tool, "t.csv", &rows);
        let args = [
            "print", &template, "--data", &table, "--yes", "--host", &host,
        ];
        tool.fails(&args, 1, reason);
        printer.check(&args);
    }
}

#[test]
fn several_receipts_need_consent_and_have_a_limit() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let template = write(&tool, "t.txt", "Number {n}\n@cut\n");
    let rows: String = (1..=501).map(|n| format!("{n}\n")).collect();
    let table = write(&tool, "t.csv", &format!("n\n{rows}"));
    let print = ["print", &template, "--data", &table, "--host", &host];
    tool.fails(&[&print[..], &["--yes"]].concat(), 1, "--rows 1-500");
    tool.fails(&[&print[..], &["--rows", "1-2"]].concat(), 2, "--yes");
    tool.fails(&[&print[..], &["--rows", "502"]].concat(), 1, "501");
    printer.check(&print);

    // One receipt needs no question.
    let printer = Printer::new();
    let host = printer.host();
    let print = ["print", &template, "--data", &table, "--host", &host];
    tool.ok(&[&print[..], &["--rows", "501-"]].concat());
    assert_eq!(count(&printer.document(), b"Number 501"), 1);
    let (code, document) = tool.json(&[&print[..], &["--rows", "3-4", "--yes"]].concat());
    assert_eq!(code, 0);
    assert_eq!(document.get("printed").number(), 2);
    assert_eq!(count(&printer.document(), b"Number 3"), 1);
    assert_eq!(count(&printer.document(), b"Number 4"), 1);
}

#[test]
fn a_failed_run_says_how_to_go_on() {
    let tool = Tool::new();
    let template = write(&tool, "t.txt", "Number {n}\n@cut\n");
    let table = write(&tool, "t.csv", "n\n1\n2\n3\n");
    // Nothing listens there any more.
    let host = Untouched::new().host();
    let args = [
        "print",
        &template,
        "--data",
        &table,
        "--rows",
        "2-",
        "--yes",
        "--host",
        &host,
        "--timeout",
        "2000",
    ];
    let run = tool.fails(&args, 4, "go on with --rows 2-3");
    assert!(run.err.contains("0 of 2 receipts were sent"), "{run:?}");
}

#[test]
fn a_drawer_opens_only_with_consent() {
    let tool = Tool::new();
    let printer = Printer::new();
    let host = printer.host();
    let template = write(&tool, "t.txt", "Paid\n@drawer\n@cut\n");
    let args = ["print", &template, "--host", &host];
    tool.fails(&args, 2, "--allow-drawer");
    // The consent to print several receipts is another one.
    tool.fails(&[&args[..], &["--yes"]].concat(), 2, "--allow-drawer");
    tool.ok(&[&args[..], &["--allow-drawer"]].concat());
    assert_eq!(count(&printer.document(), b"\x1bp\0\x19\xff"), 1);
    assert!(printer.is_done());
    let run = tool.run(&["print", &template, "--dry-run"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("opens the cash drawer"), "{run:?}");
}

#[test]
fn pictures_come_from_the_folder_of_the_template() {
    let tool = Tool::new();
    let raster = rongta_image::Raster::from_rows(1, vec![0xF0; 8]).unwrap();
    std::fs::create_dir(tool.file("designs")).unwrap();
    for name in ["secret.png", "designs/logo.png"] {
        std::fs::write(tool.file(name), raster.to_png().unwrap()).unwrap();
    }
    let template = write(&tool, "designs/t.txt", "@image {name}\n");
    let print = ["print", &template, "--output", "-", "--set"];
    let data = tool.bytes(&[&print[..], &["name=logo.png"]].concat());
    assert_eq!(count(&data, b"\x1dv0\0\x01\0\x08\0\xf0\xf0"), 1);
    let secret = tool.file("secret.png");
    for name in ["../secret.png", secret.to_str().unwrap(), "none.png"] {
        let name = format!("name={name}");
        let args = [&print[..], &[&name]].concat();
        let run = tool.fails(&args, 1, "line 1: image");
        assert!(!run.err.contains("panicked"), "{run:?}");
    }
    // From the folder of the template, not from the current one.
    let mut command = tool.command(&["print", "t.txt", "--set", "name=logo.png", "--dry-run"]);
    command.current_dir(tool.file("designs"));
    assert!(command.output().unwrap().status.success());
    let args = ["print", "-", "--set", "name=logo.png", "--dry-run"];
    let run = tool.run_with(&args, b"@image {name}\n");
    assert!(run.err.contains("stdin has no folder"), "{run:?}");
}
