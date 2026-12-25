//! `logos`, and the settings commands that send data, without a real printer.

mod common;

use common::{Printer, Tool, Untouched};
use rongta_escpos::NvLogo;
use rongta_image::Raster;

/// Two different pictures.
fn pictures(tool: &Tool) -> [String; 2] {
    [("a.png", 0xF0, 2), ("b.png", 0x81, 3)].map(|(name, row, width)| {
        let raster = Raster::from_rows(width, vec![row; 24 * usize::from(width)]).unwrap();
        let file = tool.file(name);
        std::fs::write(&file, raster.to_png().unwrap()).unwrap();
        file.to_str().unwrap().to_string()
    })
}

/// Nothing is stored in a terminal with administrator rights, which some
/// Windows PCs run the tests in.
fn is_blocked(tool: &Tool) -> bool {
    let run = tool.run(&["logos", "show", "--simulate", "ok"]);
    cfg!(windows) && run.err.contains("administrator rights")
}

/// Width of the saved copies in dots.
fn show(tool: &Tool) -> Vec<i64> {
    let (code, document) = tool.json(&["logos", "show", "--simulate", "ok"]);
    assert_eq!(code, 0);
    let logos = document.get("logos").list();
    logos
        .iter()
        .map(|logo| logo.get("width_dots").number())
        .collect()
}

#[test]
fn logos_are_uploaded_shown_exported_and_cleared() {
    let tool = Tool::new();
    if is_blocked(&tool) {
        return;
    }
    let [a, b] = pictures(&tool);
    let sim = ["--simulate", "ok"];
    assert!(show(&tool).is_empty());
    tool.fails(
        &["logos", "export", "x", "--simulate", "ok"],
        1,
        "no copies",
    );

    let upload = [&["logos", "upload", &a, &b], &sim[..]].concat();
    let run = tool.run(&upload);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(
        run.err.contains("including those stored by other programs"),
        "{run:?}"
    );
    assert!(run.err.contains("--yes"), "{run:?}");
    assert!(show(&tool).is_empty());
    tool.ok(&[&upload[..], &["--yes"]].concat());
    assert_eq!(show(&tool), [16, 24]);

    // The exported files give the same upload again.
    let folder = tool.file("export");
    let folder = folder.to_str().unwrap();
    tool.ok(&["logos", "export", folder, "--simulate", "ok"]);
    let copies = ["logo-01.png", "logo-02.png"].map(|name| {
        let file = tool.file("export").join(name);
        file.to_str().unwrap().to_string()
    });
    let bytes = |files: &[String; 2]| {
        tool.bytes(&["logos", "upload", &files[0], &files[1], "--output", "-"])
    };
    assert_eq!(bytes(&copies), bytes(&[a, b]));
    tool.fails(
        &["logos", "export", folder, "--simulate", "ok"],
        1,
        "not empty",
    );

    // A printer that is not ready keeps its logos, and the copies stay.
    tool.fails(
        &["logos", "clear", "--yes", "--simulate", "offline"],
        4,
        "were not changed",
    );
    assert_eq!(show(&tool).len(), 2);
    tool.fails(&["logos", "clear", "--simulate", "ok"], 2, "--yes");
    tool.ok(&["logos", "clear", "--yes", "--simulate", "ok"]);
    assert!(show(&tool).is_empty());
}

#[test]
fn the_bytes_are_those_of_the_library() {
    let tool = Tool::new();
    let [a, _] = pictures(&tool);
    let logo = NvLogo::from_raster(2, &[0xF0; 48]).unwrap();
    let mut wanted = b"\x1b@".to_vec();
    wanted.extend(rongta_escpos::nv_logo_define(&[logo]).unwrap());
    assert_eq!(
        tool.bytes(&["logos", "upload", &a, "--output", "-"]),
        wanted
    );
    let clear = tool.bytes(&["logos", "clear", "--output", "-"]);
    assert_eq!(clear, b"\x1b@\x1cq\x01\x01\0\x01\0\0\0\0\0\0\0\0\0");

    let printer = Printer::new();
    tool.ok(&["logos", "print", "2", "--host", &printer.host()]);
    let printed = printer.document();
    assert_eq!(printed, b"\x1b@\x1cp\x02\0\x1bd\x04\x1dV\x01");
    assert_eq!(
        tool.bytes(&["logos", "print", "2", "--output", "-"]),
        printed
    );
    tool.fails(&["logos", "print", "0"], 2, "1..=64");
}

#[test]
fn logos_are_only_changed_over_usb() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let [a, _] = pictures(&tool);
    for command in [
        &["logos", "upload", &a, "--yes"][..],
        &["logos", "clear", "--yes"],
        &["logos", "show"],
    ] {
        for place in [["--host", &host], ["--queue", "Till"]] {
            tool.fails(&[command, &place].concat(), 2, "cannot use");
        }
    }
    let args = ["logos", "print", "1", "--dry-run", "--host", &host];
    tool.ok(&args);
    printer.check(&args);
}

#[test]
fn settings_can_be_written_instead_of_sent() {
    let tool = Tool::new();
    let printer = Untouched::new();
    let host = printer.host();
    let settings = ["settings", "--simulate", "ok"];
    let sent = |args: &[&str]| tool.bytes(&[&settings[..], args, &["--output", "-"]].concat());
    let before = sent(&["apply"]);
    // Narrower paper sends another print width, and is not saved.
    let narrow = sent(&["set", "paper_width", "58", "--apply"]);
    assert_ne!(narrow, before);
    assert_eq!(sent(&["apply"]), before);
    tool.ok(&[&settings[..], &["set", "paper_width", "58"]].concat());
    assert_eq!(sent(&["apply"]), narrow);
    // The default profile needs no printer at all.
    assert_eq!(
        tool.bytes(&["settings", "--default", "apply", "--output", "-"]),
        before
    );

    // The frames need a confirmation only when they are sent.
    let group = ["send-group", "black-mark"];
    assert!(sent(&group).starts_with(b"\x1f"));
    let listing = tool.ok(&[&settings[..], &group, &["--dry-run"]].concat());
    assert!(
        listing.contains("CHANGES THE PRINTER'S SETTINGS"),
        "{listing}"
    );
    let run = tool.run(&[&settings[..], &group].concat());
    assert!(run.code == 2 && run.err.contains("--confirm"), "{run:?}");
    tool.fails(
        &["settings", "set", "paper_width", "58", "--dry-run"],
        2,
        "--apply",
    );

    let args = ["settings", "apply", "--dry-run", "--host", &host];
    tool.ok(&args);
    printer.check(&args);
}
