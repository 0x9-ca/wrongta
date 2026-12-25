//! The commands that send prepared data, against a virtual printer.

mod common;

use common::{Printer, Tool, Untouched, Value};

/// Print with `args` and check that `--output` gives the same bytes.
fn printed(tool: &Tool, printer: &Printer, args: &[&str]) -> Vec<u8> {
    tool.ok(&[&["--host", &printer.host()], args].concat());
    let document = printer.document();
    assert_eq!(tool.bytes(&[args, &["--output", "-"]].concat()), document);
    document
}

#[test]
fn the_printer_gets_the_bytes_that_output_writes() {
    let tool = Tool::new();
    let printer = Printer::new();
    for (args, wanted) in [
        (&["init"][..], &b"\x1b@"[..]),
        (&["cut"], b"\n\x1dV\x01"),
        (&["cut", "--mode", "full", "--feed", "0"], b"\x1dV\0"),
        (&["feed"], b"\n"),
        (&["feed", "3"], b"\n\n\n"),
        (&["feed", "--mm", "40"], b"\x1bJ\xff\x1bJ\x41"),
        (&["drawer"], b"\x1bp\0\x19\xff"),
        (&["drawer", "--pin", "5"], b"\x1bp\x01\x19\xff"),
        (&["beep"], b"\x1bB\x01\x02"),
        (&["beep", "--times", "3", "--length", "9"], b"\x1bB\x03\x09"),
        (&["send", "--hex", "1b 40 0a"], b"\x1b@\n"),
        (&["send", "--text", "Caf\u{e9}"], "Caf\u{e9}".as_bytes()),
    ] {
        assert_eq!(printed(&tool, &printer, args), wanted, "{args:?}");
    }
    assert!(printed(&tool, &printer, &["test"]).starts_with(b"\x1b@\x1ba\x01"));
    assert!(printer.is_done());
}

#[test]
fn a_file_or_stdin_is_sent_as_it_is() {
    let tool = Tool::new();
    let printer = Printer::new();
    // Every byte value, inside an image so that none of them is a command.
    let mut data = b"\x1b@\x1dv0\0\x10\0\x10\0".to_vec();
    data.extend(0..=255);
    let file = tool.file("receipt.bin");
    std::fs::write(&file, &data).unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(printed(&tool, &printer, &["send", "--file", file]), data);
    let run = tool.run_with(&["send", "--file", "-", "--host", &printer.host()], &data);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(printer.document(), data);

    // The copy is as good as the original.
    let copy = tool.file("copy.bin");
    let copy = copy.to_str().unwrap();
    let said = tool.ok(&["send", "--file", file, "--output", copy]);
    assert!(said.contains("nothing was sent"), "{said}");
    assert_eq!(std::fs::read(copy).unwrap(), data);

    let missing = tool.file("missing").to_str().unwrap().to_string();
    tool.fails(&["send", "--file", &missing], 1, &missing);
    let run = tool.run_with(&["send", "--file", "-", "--simulate", "ok"], b"");
    assert!(run.err.contains("nothing to send"), "{run:?}");
}

#[test]
fn a_dry_run_lists_the_commands() {
    let tool = Tool::new();
    let args = ["send", "--hex", "1b 40 41 42 0a 1d 56 00", "--dry-run"];
    let listing = tool.ok(&args);
    let lines: Vec<&str> = listing.lines().collect();
    assert!(lines[0].starts_with("000000  ESC @"), "{listing}");
    assert_eq!(lines.last(), Some(&"8 bytes, nothing was sent"));
    let (code, document) = tool.json(&args);
    assert_eq!(code, 0);
    assert_eq!(document.get("bytes").number(), 8);
    assert_eq!(document.get("policy").str(), "send");
    let commands = document.get("commands").list();
    assert_eq!(commands[0].get("command").str(), "ESC @");
    assert_eq!(commands.last().unwrap().get("offset").number(), 5);

    // What would be refused is refused, and not written either.
    let file = tool.file("bad.bin");
    let bad = [
        "send",
        "--hex",
        "1f 77 01",
        "--output",
        file.to_str().unwrap(),
    ];
    tool.fails(&bad, 1, "nothing was sent");
    assert!(!file.exists());
    // What needs a confirmation is only named.
    let run = tool.run(&["send", "--hex", "10 05 02", "--dry-run"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("would need a confirmation"), "{run:?}");

    tool.fails(&["init", "--dry-run", "--output", "-"], 2, "stdout");
    assert_eq!(tool.json(&["init", "--output", "-"]).0, 2);
}

#[test]
fn decode_explains_data_and_names_what_is_dangerous() {
    let tool = Tool::new();
    let run = tool.run(&["decode", "--hex", "1b 40 41 1f 77 01"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.starts_with("000000  ESC @"), "{run:?}");
    assert!(
        run.err.contains("warning: forbidden command at byte 3"),
        "{run:?}"
    );
    let run = tool.run_with(&["--json", "decode", "-"], b"\x1b@\x10\x05\x02");
    let document = Value::parse(&run.out);
    assert_eq!(document.get("policy").str(), "confirm");
    let finding = &document.get("findings").list()[0];
    assert_eq!(finding.get("offset").number(), 2);
    assert_eq!(finding.get("policy").str(), "confirm");
    tool.fails(&["decode"], 2, "Usage:");
    tool.fails(&["decode", "x", "--hex", "1b"], 2, "cannot be used with");
}

#[test]
fn without_a_printer_nothing_is_contacted() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let file = tool.file("out.bin");
    let file = file.to_str().unwrap();
    for command in [
        &["test"][..],
        &["init"],
        &["cut"],
        &["feed", "2"],
        &["drawer"],
        &["beep"],
        &["send", "--text", "x"],
    ] {
        for option in [&["--dry-run"][..], &["--output", file], &["--output", "-"]] {
            let args = [command, option, &["--host", &host]].concat();
            let run = tool.command(&args).output().unwrap();
            assert!(run.status.success(), "{args:?}: {run:?}");
            printer.check(&args);
        }
    }
    let args = ["query", "--hex", "1d 49 43", "--dry-run", "--host", &host];
    tool.ok(&args);
    printer.check(&args);
}

#[test]
fn settings_and_logos_are_not_changed_over_the_network() {
    let tool = Tool::new();
    let printer = Untouched::new();
    // A Rongta configuration command, and a logo.
    for hex in [
        "1f 1b 1f 53 01",
        "1c 71 01 01 00 01 00 00 00 00 00 00 00 00 00",
    ] {
        for command in ["send", "query"] {
            let args = [command, "--yes", "--hex", hex, "--host", &printer.host()];
            tool.fails(&args, 1, "only be changed over USB");
            printer.check(&args);
        }
    }
}

#[test]
fn an_answer_is_shown_as_hex_and_text() {
    let tool = Tool::new();
    let printer = Printer::new();
    let args = ["query", "--hex", "10 04 01", "--host", &printer.host()];
    let answer = tool.ok(&args);
    assert_eq!(answer.lines().next(), Some("12"), "{answer}");
    let (code, document) = tool.json(&args);
    assert_eq!(code, 0);
    assert_eq!(document.get("hex").str(), "12");
    assert_eq!(document.get("text").str(), ".");
    // Text is no question, so nothing comes back.
    let args = [
        "query",
        "--hex",
        "41",
        "--timeout",
        "300",
        "--host",
        &printer.host(),
    ];
    tool.fails(&args, 4, "");
}

#[test]
#[cfg(not(windows))]
fn a_queue_needs_windows() {
    let tool = Tool::new();
    let run = tool.run(&["init", "--queue", "Till"]);
    assert_eq!(run.code, 1, "{run:?}");
    // Without the printer it does not matter where the data would have gone.
    tool.ok(&["init", "--queue", "Till", "--dry-run"]);
}
