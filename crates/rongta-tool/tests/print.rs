//! The commands that lay out what they print.

mod common;

use common::{Printer, Tool, Untouched};

/// The start and the end of every page on 80 mm paper.
const START: &[u8] = b"\x1b@\x1dW\x40\x02";
const END: &[u8] = b"\n\n\n\x1dVB\0\x1b@";

fn has(data: &[u8], part: &[u8]) -> bool {
    data.windows(part.len()).any(|window| window == part)
}

/// A PNG file with a black square on white, `size` pixels wide and high.
fn picture(tool: &Tool, name: &str, size: usize) -> String {
    let file = tool.file(name);
    let mut rows = Vec::new();
    for y in 0..size {
        rows.extend((0..size / 8).map(|x| {
            if y < size / 2 && x < size / 16 {
                0xFF
            } else {
                0
            }
        }));
    }
    let raster = rongta_image::Raster::from_rows((size / 8) as u16, rows).unwrap();
    std::fs::write(&file, raster.to_png().unwrap()).unwrap();
    file.to_str().unwrap().to_string()
}

#[test]
fn the_printer_gets_the_bytes_that_output_writes() {
    let tool = Tool::new();
    let printer = Printer::new();
    let logo = picture(&tool, "logo.png", 64);
    for (args, wanted) in [
        (
            &["text", "Table 4", "2 x Espresso"][..],
            &b"Table 4\n2 x Espresso\n"[..],
        ),
        (
            &["text", "Caf\u{e9}", "--bold", "--size", "2x1"],
            b"\x1d!\x10\x1bE\x01Caf",
        ),
        (
            &["barcode", "ean13", "400638133393"],
            b"\x1dkC\x0d4006381333931",
        ),
        (
            &["barcode", "code128", "A-1", "--width", "2"],
            b"\x1dw\x02\x1dkI",
        ),
        (
            &["qr", "url", "https://example.com"],
            b"1P0https://example.com",
        ),
        (
            &["qr", "--size", "3", "phone", "+49 30 1234"],
            b"\x1d(k\x03\x001C\x03",
        ),
        (&["pdf417", "Hello"], b"\x1d(k\x08\x000P0Hello"),
        (
            &["image", &logo],
            b"\x1dv0\0\x08\0\x40\0\xff\xff\xff\xff\0\0\0\0",
        ),
    ] {
        tool.ok(&[&["--host", &printer.host()], args].concat());
        let document = printer.document();
        assert!(document.starts_with(START), "{args:?}");
        assert!(document.ends_with(END), "{args:?}");
        assert!(has(&document, wanted), "{args:?}: {document:x?}");
        assert_eq!(tool.bytes(&[args, &["--output", "-"]].concat()), document);
    }
}

#[test]
fn text_comes_from_arguments_a_file_or_stdin() {
    let tool = Tool::new();
    let wanted = tool.bytes(&["text", "One", "Two", "--output", "-"]);
    let file = tool.file("lines.txt");
    std::fs::write(&file, "One\r\nTwo\r\n").unwrap();
    let file = file.to_str().unwrap();
    assert_eq!(
        tool.bytes(&["text", "--file", file, "--output", "-"]),
        wanted
    );
    let copy = tool.file("copy.bin");
    let run = tool.run_with(
        &["text", "--file", "-", "--output", copy.to_str().unwrap()],
        b"One\nTwo\n",
    );
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read(copy).unwrap(), wanted);
    // The end of the last line is no part of a code either.
    let wanted = tool.bytes(&["qr", "text", "One\r\nTwo", "--output", "-"]);
    assert_eq!(
        tool.bytes(&["qr", "text", "--file", file, "--output", "-"]),
        wanted
    );
    // Text cannot smuggle in a command.
    std::fs::write(file, b"\x1bp0").unwrap();
    tool.fails(
        &["text", "--file", file, "--dry-run"],
        1,
        "control character",
    );
    // The Windows code page would print wrong letters.
    std::fs::write(file, b"Caf\xe9").unwrap();
    tool.fails(&["text", "--file", file, "--dry-run"], 1, "UTF-8");

    tool.fails(
        &["text", "\u{65e5}", "--dry-run"],
        1,
        "no character for \u{65e5}",
    );
    let run = tool.run(&["text", "\u{65e5}", "--replace-missing", "--dry-run"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.err.contains("warning: the printer has no character"),
        "{run:?}"
    );
}

#[test]
fn what_does_not_fit_names_the_largest_size_that_does() {
    let tool = Tool::new();
    let small = picture(&tool, "small.png", 64);
    for (args, option, largest) in [
        (
            &["barcode", "ean13", "4006381333931", "--paper", "58"][..],
            "--width",
            4,
        ),
        (
            &["qr", "url", "https://example.com", "--paper", "58"],
            "--size",
            15,
        ),
        (
            &["pdf417", "Hello", "--columns", "6", "--paper", "80"],
            "--module-width",
            3,
        ),
    ] {
        let too_large = (largest + 1).to_string();
        let run = tool.run(&[args, &[option, &too_large, "--dry-run"]].concat());
        assert_eq!(run.code, 1, "{run:?}");
        assert!(run.err.contains(&format!("{option} {largest}")), "{run:?}");
        assert!(run.out.is_empty(), "{run:?}");
        tool.ok(&[args, &[option, &largest.to_string(), "--dry-run"]].concat());
    }
    let run = tool.run(&["image", &small, "--paper", "58", "--width", "385"]);
    assert!(run.err.contains("--width 384"), "{run:?}");
    let long = "X".repeat(60);
    tool.fails(
        &["barcode", "code39", &long, "--dry-run"],
        1,
        "the paper has 576",
    );
    tool.fails(
        &["barcode", "ean13", "4006381333932", "--dry-run"],
        1,
        "check digit",
    );
    // A small code is printed, but nobody should wonder why it is not read.
    let long = "x".repeat(1500);
    let run = tool.run(&[
        "qr",
        "text",
        &long,
        "--paper",
        "58",
        "--ec",
        "l",
        "--dry-run",
    ]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("phones have trouble"), "{run:?}");
}

#[test]
fn a_wifi_password_stays_out_of_what_is_shown() {
    let tool = Tool::new();
    let args = ["qr", "wifi", "Cafe", "--password", "espresso1", "--dry-run"];
    let run = tool.run(&args);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(!format!("{run:?}").contains("espresso1"), "{run:?}");
    let (_, document) = tool.json(&args);
    assert!(!format!("{document:?}").contains("espresso1"));

    // The code itself has it, also when it comes from stdin.
    let direct = tool.bytes(&[
        "qr",
        "wifi",
        "Cafe",
        "--password",
        "espresso1",
        "--output",
        "-",
    ]);
    assert!(has(&direct, b"WIFI:T:WPA;S:Cafe;P:espresso1;;"));
    let file = tool.file("wifi.bin");
    let file = file.to_str().unwrap();
    let args = ["qr", "wifi", "Cafe", "--password-stdin", "--output", file];
    let run = tool.run_with(&args, b"espresso1\r\n");
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(std::fs::read(file).unwrap(), direct);
    assert_eq!(tool.run_with(&args, b"\n").code, 1);
    tool.fails(
        &["qr", "wifi", "Cafe", "--password", "short", "--dry-run"],
        1,
        "password",
    );
}

#[cfg(unix)]
#[test]
fn files_with_a_password_are_for_the_user_only() {
    use std::os::unix::fs::PermissionsExt;
    let tool = Tool::new();
    let name = |name: &str| tool.file(name).to_str().unwrap().to_owned();
    let mode = |file: &str| std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
    let (data, picture, drawn) = (name("qr.bin"), name("qr.png"), name("drawn.png"));
    let qr = ["qr", "wifi", "Cafe", "--password", "espresso1"];
    // Others can read the file that is replaced.
    std::fs::write(&data, b"old").unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o644)).unwrap();
    tool.ok(&[&qr[..], &["--output", &data]].concat());
    tool.ok(&[&qr[..], &["--preview", &picture]].concat());
    tool.ok(&["render", &data, "--output", &drawn]);
    let (export, setup) = (name("export.ini"), name("setup.txt"));
    let demo = ["--simulate", "ok"];
    tool.ok(&[&["settings", "export", "--file", &export, "--with-secrets"], &demo[..]].concat());
    tool.ok(&[&["backup", &setup, "--with-secrets"], &demo[..]].concat());
    for file in [&data, &picture, &drawn, &export, &setup] {
        assert_eq!(mode(file), 0o600, "{file}");
    }

    // Anything else is as readable as every new file.
    let (other, usual) = (name("text.bin"), name("usual"));
    std::fs::write(&usual, b"").unwrap();
    tool.ok(&["text", "Open", "--output", &other]);
    assert_eq!(mode(&other), mode(&usual));
}

#[test]
fn a_preview_is_a_picture_and_sends_nothing() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let logo = picture(&tool, "logo.png", 64);
    let file = tool.file("page.png");
    for command in [
        &["text", "x"][..],
        &["barcode", "ean8", "1234567"],
        &["qr", "text", "x"],
        &["pdf417", "x"],
        &[
            "image", &logo, "--dither", "atkinson", "--rotate", "90", "--width", "50%",
        ],
        &["test"],
        &["test", "--sheet", "ruler"],
        &["test", "--code-page", "16"],
        &["name-slip", "--name", "Till 1"],
    ] {
        for option in [
            &["--preview", file.to_str().unwrap()][..],
            &["--dry-run"],
            &["--output", "-"],
        ] {
            let args = [command, option, &["--host", &host]].concat();
            let run = tool.command(&args).output().unwrap();
            assert!(run.status.success(), "{args:?}: {run:?}");
            printer.check(&args);
        }
        assert!(
            std::fs::read(&file).unwrap().starts_with(b"\x89PNG"),
            "{command:?}"
        );
        std::fs::remove_file(&file).unwrap();
    }
    let file = file.to_str().unwrap();
    for args in [
        ["--preview", "-", "--dry-run", "--quiet"],
        ["--preview", "-", "--output", file],
        ["--preview", file, "--output", "-"],
    ] {
        tool.fails(&[&["text", "x"], &args[..]].concat(), 2, "Name a file");
    }
    // Both in files is fine.
    let bytes = tool.file("page.bin");
    let both = ["--preview", file, "--output", bytes.to_str().unwrap()];
    tool.ok(&[&["text", "x"], &both[..]].concat());
    assert!(std::path::Path::new(file).exists() && bytes.exists());
}

#[test]
fn a_blank_picture_is_an_error() {
    let tool = Tool::new();
    let logo = picture(&tool, "logo.png", 64);
    let bright = [
        "image",
        &logo,
        "--brightness",
        "100",
        "--dither",
        "threshold:1",
        "--trim",
    ];
    // Black stays black, whatever the brightness.
    tool.ok(&[&bright[..], &["--dry-run"]].concat());
    let white = tool.file("white.png");
    let raster = rongta_image::Raster::from_rows(1, vec![0; 8]).unwrap();
    std::fs::write(&white, raster.to_png().unwrap()).unwrap();
    let white = white.to_str().unwrap();
    tool.fails(&["image", white, "--dry-run"], 1, "blank");
    let run = tool.run(&["image", white, "--invert", "--dry-run"]);
    assert!(run.err.contains("almost completely black"), "{run:?}");
    tool.fails(&["image", "missing.png", "--dry-run"], 1, "missing.png");
}

#[test]
fn test_sheets_are_listed_and_printed() {
    let tool = Tool::new();
    let (code, document) = tool.json(&["test", "--list-sheets"]);
    assert_eq!(code, 0);
    let sheets = document.get("sheets").list();
    assert_eq!(sheets.len(), 6);
    for sheet in sheets {
        assert!(sheet.get("paper_cm").number() > 0);
        let name = sheet.get("name").str();
        let data = tool.bytes(&["test", "--sheet", name, "--output", "-"]);
        let wanted = rongta_escpos::sheets::Sheet::from_id(name)
            .unwrap()
            .build(576);
        assert_eq!(data, wanted, "{name}");
    }
}

#[test]
fn a_name_slip_says_which_printer_it_is() {
    let tool = Tool::new();
    let printer = Printer::new();
    let host = printer.host();
    tool.ok(&["name-slip", "--host", &host]);
    assert!(has(&printer.document(), host.as_bytes()));
    tool.ok(&["name-slip", "--name", "Till 1", "--host", &host]);
    let slip = printer.document();
    assert!(has(&slip, b"Till 1") && has(&slip, host.as_bytes()));
    tool.ok(&["name-slip", "--simulate", "ok"]);
    tool.fails(&["name-slip", "--dry-run"], 2, "--name");
}

#[test]
fn render_draws_data_as_picture_or_text() {
    let tool = Tool::new();
    let data = tool.file("page.bin");
    let data = data.to_str().unwrap();
    tool.ok(&["text", "Hello", "--align", "right", "--output", data]);
    let picture = tool.file("page.png");
    let drawn = tool.ok(&[
        "render",
        data,
        "--text",
        "--output",
        picture.to_str().unwrap(),
    ]);
    assert_eq!(drawn.lines().next().unwrap().trim(), "Hello");
    assert!(std::fs::read(&picture).unwrap().starts_with(b"\x89PNG"));
    let (_, document) = tool.json(&["render", data, "--text", "--paper", "58"]);
    assert_eq!(document.get("width_dots").number(), 384);
    assert!(document.get("text").str().contains("Hello"));
    // The preview is the same picture.
    let preview = tool.file("preview.png");
    tool.ok(&[
        "text",
        "Hello",
        "--align",
        "right",
        "--preview",
        preview.to_str().unwrap(),
    ]);
    assert_eq!(
        std::fs::read(preview).unwrap(),
        std::fs::read(&picture).unwrap()
    );
    tool.fails(
        &["render", "--hex", "1b 40", "--output", "x"],
        1,
        "nothing would be printed",
    );
    tool.fails(&["render", data, "--text", "--output", "-"], 2, "stdout");
}
