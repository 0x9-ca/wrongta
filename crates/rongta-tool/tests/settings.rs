//! The settings commands, on a settings folder of their own.

mod common;

use std::fs;
use std::process::Stdio;

use common::{text, Tool, Value};

const DEMO: [&str; 2] = ["--simulate", "ok"];
const DEMO_FILE: &str = "RongtaUSB_PORT_SN-DEMO0001.ini";

/// `settings` with the simulated printer.
fn demo<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&["settings"], args, &DEMO].concat()
}

/// `settings` with the default profile.
fn default<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&["settings", "--default"], args].concat()
}

fn write(tool: &Tool, name: &str, content: &str) -> String {
    let path = tool.file(name);
    fs::write(&path, content).unwrap();
    path.to_str().unwrap().to_string()
}

fn profile(tool: &Tool, name: &str, content: &str) {
    fs::create_dir_all(tool.settings()).unwrap();
    fs::write(tool.settings().join(name), content).unwrap();
}

/// The number of saved profiles.
fn profiles(tool: &Tool) -> usize {
    let files = fs::read_dir(tool.settings()).unwrap();
    files.filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "ini")).count()
}

#[test]
fn a_printer_and_the_default_profile_have_their_own_files() {
    let tool = Tool::new();
    let out = tool.ok(&demo(&["set", "density", "3"]));
    assert!(
        out.contains("saved settings to") && out.contains(DEMO_FILE),
        "{out}"
    );
    assert!(out.contains("Print density: 3"), "{out}");
    let out = tool.ok(&default(&["set", "density", "5"]));
    assert!(out.contains("saved the default profile to"), "{out}");
    assert_eq!(tool.ok(&demo(&["get", "density"])), "3\n");
    assert_eq!(tool.ok(&default(&["get", "density"])), "5\n");
    assert_eq!(profiles(&tool), 2);

    let list = tool.ok(&demo(&["list"]));
    assert!(list.starts_with("profile: ") && list.lines().next().unwrap().contains(DEMO_FILE));
    assert_eq!(tool.ok(&demo(&["load"])), list);
    let list = tool.ok(&default(&["list"]));
    assert!(
        list.lines().next().unwrap().ends_with("default.ini"),
        "{list}"
    );
}

#[test]
fn commands_that_run_at_the_same_moment_lose_no_change() {
    let tool = Tool::new();
    let changes = [
        ("density", "3"),
        ("network_ip", "10.1.2.3"),
        ("network_mask", "255.0.0.0"),
        ("serial_baud", "9600"),
        ("wifi_ssid", "shop"),
    ];
    let runs = changes.map(|(id, value)| {
        let mut command = tool.command(&demo(&["set", id, value]));
        command.stdout(Stdio::null()).spawn().unwrap()
    });
    for mut run in runs {
        assert!(run.wait().unwrap().success());
    }
    for (id, value) in changes {
        assert_eq!(tool.ok(&demo(&["get", id])).trim(), value, "{id}");
    }
    assert_eq!(profiles(&tool), 1);
}

#[test]
fn the_listing_says_where_the_values_come_from() {
    let tool = Tool::new();
    let first = |args: &[&str]| tool.ok(args).lines().next().unwrap().to_string();
    assert!(first(&demo(&["load"])).ends_with("(using the built-in defaults)"));
    assert!(first(&default(&["list"])).ends_with("(using the built-in defaults)"));
    tool.ok(&default(&["save"]));
    assert!(first(&demo(&["load"])).ends_with("default.ini)"));
    // The queue keeps these, so there is no value to show.
    let list = tool.ok(&default(&["list"]));
    let line = |id: &str| {
        let mut lines = list
            .lines()
            .filter(|l| l.split_whitespace().next() == Some(id));
        lines.next().unwrap().to_string()
    };
    assert!(line("code_page").ends_with("(kept by the Windows queue, see queue-settings)"));
    assert!(line("paper_width").contains("80 mm"));
    let (_, document) = tool.json(&default(&["list"]));
    let settings = document.get("settings").list();
    let get = |id: &str| settings.iter().find(|s| s.get("id").str() == id).unwrap();
    assert_eq!(get("code_page").get("value"), &Value::Null);
    assert_eq!(get("code_page").get("kept_by").str(), "windows-queue");
    assert_eq!(get("paper_width").get("value").number(), 80);
    assert_eq!(get("wifi_key").get("is_set"), &Value::Bool(false));
}

/// Without a printer, also when Windows cannot list them, the saved default
/// profile is used and not the built-in defaults.
#[cfg(not(windows))]
#[test]
fn without_a_printer_no_saved_value_is_lost() {
    let tool = Tool::new();
    for (id, value) in [("wifi_ssid", "shop"), ("density", "3")] {
        let run = tool.run(&["settings", "set", id, value]);
        assert_eq!(run.code, 0, "{run:?}");
        assert!(run.err.contains("changes the default profile"), "{run:?}");
    }
    assert_eq!(tool.ok(&["settings", "get", "wifi_ssid"]), "shop\n");
    assert_eq!(tool.ok(&["settings", "get", "density"]), "3\n");
    tool.fails(&["settings", "apply"], 1, "cannot enumerate printers");
    tool.fails(
        &["settings", "list", "--id", "serial:X"],
        1,
        "cannot enumerate printers",
    );
}

#[test]
fn several_values_are_saved_together_or_not_at_all() {
    let tool = Tool::new();
    let out = tool.ok(&demo(&[
        "set",
        "paper_width",
        "58",
        "wifi_ssid",
        " my shop ",
        "density",
        "4",
    ]));
    // `get` is exact, and the others make the spaces visible.
    assert_eq!(tool.ok(&demo(&["get", "wifi_ssid"])), " my shop \n");
    assert!(out.contains(": \" my shop \"\n"), "{out}");
    let out = tool.ok(&demo(&["diff"]));
    assert!(out.contains("(empty) -> \" my shop \"\n"), "{out}");
    let before = text(&tool.settings().join(DEMO_FILE));
    tool.fails(
        &demo(&["set", "paper_width", "80", "density", "99"]),
        1,
        "density",
    );
    tool.fails(
        &demo(&["set", "paper_width", "80", "code_page", "16"]),
        1,
        "Windows queue",
    );
    tool.fails(
        &demo(&["set", "paper_width", "80", "density"]),
        2,
        "has no value",
    );
    tool.fails(
        &demo(&["set", "paper_width", "80", "nope", "1"]),
        1,
        "unknown setting nope",
    );
    assert_eq!(text(&tool.settings().join(DEMO_FILE)), before);
}

#[test]
fn set_says_what_happens_to_the_value() {
    let tool = Tool::new();
    let out = tool.ok(&demo(&["set", "density", "3"]));
    assert!(out.contains("RP332 does not support it"), "{out}");
    let out = tool.ok(&demo(&["set", "black_mark", "on"]));
    assert!(out.contains("settings send-group black-mark"), "{out}");
    let out = tool.ok(&demo(&["set", "paper_width", "58"]));
    assert!(!out.contains("note:"), "{out}");
}

#[test]
fn a_queue_mode_is_sent_but_never_saved() {
    let tool = Tool::new();
    let out = tool.ok(&demo(&["set", "code_page", "16", "--apply"]));
    assert!(out.contains("this command did not save it"), "{out}");
    assert!(!tool.settings().exists());
    let out = tool.ok(&demo(&[
        "set",
        "paper_width",
        "58",
        "code_page",
        "16",
        "--apply",
    ]));
    assert!(out.contains("including paper_width"), "{out}");
    assert!(!text(&tool.settings().join(DEMO_FILE)).contains("code_page"));
    let out = tool.ok(&demo(&["apply"]));
    assert!(
        out.contains("paper_width") && out.contains("58 mm"),
        "{out}"
    );
}

#[test]
fn a_file_that_cannot_be_read_is_never_replaced() {
    let tool = Tool::new();
    // Something that exists and cannot be read as a file, on every system.
    let path = tool.settings().join(DEMO_FILE);
    fs::create_dir_all(path.join("inside")).unwrap();
    for args in [
        &["set", "density", "3"][..],
        &["save"],
        &["reset"],
        &["list"],
        &["get", "density"],
        &["apply"],
        &["export", "--file", "-"],
    ] {
        tool.fails(&demo(args), 1, DEMO_FILE);
        assert!(path.join("inside").is_dir(), "{args:?}");
    }
    assert_eq!(profiles(&tool), 1);
}

/// The demo printer was named after its USB connection while another one with
/// its serial number was connected, and its settings were saved then.
#[test]
fn settings_under_another_name_are_mentioned_until_there_are_new_ones() {
    let tool = Tool::new();
    let other = rongta_app::settings_file_name("RongtaUSB PORT:ID-5&2a5d1e1&0&1");
    profile(&tool, &other, "[base]\npaper_width=58\n[communication]\nnetwork_ip=192.168.7.50\n");
    let path = tool.settings().join(&other);
    let import = ["import", "--id", "serial:DEMO0001", "--file", path.to_str().unwrap()];
    let advice = format!("settings import --id \"{}\" --file \"{}\"", import[2], import[4]);
    for args in [
        &["list"][..],
        &["get", "paper_width"],
        &["export", "--file", "-"],
        &["apply"],
        &["send-group", "ethernet-address", "--confirm", "ethernet-address"],
        &["diff"],
    ] {
        let run = tool.run(&demo(args));
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        assert_eq!(run.err.matches(&advice).count(), 1, "{args:?}: {run:?}");
    }
    let (_, document) = tool.json(&demo(&["list"]));
    let warnings = document.get("warnings").list();
    assert!(warnings.iter().any(|w| w.str().contains(&advice)), "{document:?}");
    // Other settings of a user are no reason for the warning.
    let run = tool.run(&default(&["list"]));
    assert!(!run.err.contains("another name"), "{run:?}");

    // The advice works, and following it is not answered with the same advice.
    let run = tool.run(&demo(&import));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.is_empty(), "{run:?}");
    for (id, value) in [("paper_width", "58"), ("network_ip", "192.168.7.50")] {
        let run = tool.run(&demo(&["get", id]));
        assert!(run.out.contains(value) && run.err.is_empty(), "{run:?}");
    }
    assert!(path.exists());
}

#[test]
fn a_damaged_file_is_copied_before_it_is_replaced() {
    let tool = Tool::new();
    let old = "[base]\ndensity=4\nfuture_key=5\n";
    profile(&tool, DEMO_FILE, old);
    let run = tool.run(&demo(&["set", "speed", "0"]));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("future_key"), "{run:?}");
    let copy = tool.settings().join(format!("{DEMO_FILE}.bak-1"));
    assert!(run.out.contains(copy.to_str().unwrap()), "{run:?}");
    assert_eq!(text(&copy), old);
    assert_eq!(tool.ok(&demo(&["get", "density"])), "4\n");
}

#[test]
fn an_import_changes_only_what_the_file_has() {
    let tool = Tool::new();
    tool.ok(&demo(&[
        "set", "wifi_key", "secret12", "density", "4", "speed", "0",
    ]));
    let partial = write(&tool, "partial.ini", "[base]\ndensity=7\ncode_page=16\n");
    let run = tool.run(&demo(&["import", "--file", &partial]));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.out.contains("density") && run.out.contains("4 -> 7"),
        "{run:?}"
    );
    assert!(run.err.contains("code_page was skipped"), "{run:?}");
    assert_eq!(
        tool.ok(&demo(&["get", "wifi_key", "--with-secrets"])),
        "secret12\n"
    );

    let before = text(&tool.settings().join(DEMO_FILE));
    for (name, content, reason) in [
        ("empty.ini", "", "contains no settings"),
        (
            "typo.ini",
            "[base]\ndensity=1\ndensitty=9\n",
            "unknown setting",
        ),
        ("range.ini", "[base]\ndensity=99\nspeed=0\n", "density"),
        (
            "backup.txt",
            "; wrongta-backup format 1\n; rongta-settings format 2\n[base]\ndensity=2\n",
            "restore",
        ),
        ("future.txt", "; wrongta-backup format 9\n", "newer version"),
    ] {
        let file = write(&tool, name, content);
        tool.fails(&demo(&["import", "--file", &file]), 1, reason);
    }
    let missing = tool.file("missing.ini");
    tool.fails(
        &demo(&["import", "--file", missing.to_str().unwrap()]),
        1,
        "cannot read",
    );
    assert_eq!(text(&tool.settings().join(DEMO_FILE)), before);
}

#[test]
fn secrets_leave_the_profile_only_on_request() {
    let tool = Tool::new();
    tool.ok(&demo(&["set", "wifi_key", "secret12"]));
    let file = tool.file("out.ini");
    let path = file.to_str().unwrap();
    let run = tool.run(&demo(&["export", "--file", path]));
    assert_eq!(run.code, 0);
    assert!(run.err.contains("--with-secrets"), "{run:?}");
    assert!(!text(&file).contains("wifi_key"));
    tool.ok(&demo(&["export", "--file", path, "--with-secrets"]));
    assert!(text(&file).contains("wifi_key=secret12"));
    assert!(tool
        .ok(&demo(&["export", "--file", "-", "--with-secrets"]))
        .contains("secret12"));
    tool.fails(&demo(&["get", "wifi_key"]), 2, "secret");
    for args in [&["list"][..], &["diff"], &["export", "--file", "-"]] {
        let run = tool.run(&demo(args));
        assert_eq!(run.code, 0);
        assert!(
            !run.out.contains("secret12") && !run.err.contains("secret12"),
            "{run:?}"
        );
        if args[0] != "export" {
            let (_, document) = tool.json(&demo(args));
            assert!(!format!("{document:?}").contains("secret12"));
        }
    }
    let both = [&["--json"], &demo(&["export", "--file", "-"])[..]].concat();
    assert_eq!(tool.run(&both).code, 2);
}

#[test]
fn a_file_is_checked_without_a_printer() {
    let tool = Tool::new();
    let good = write(&tool, "good.ini", "[base]\ndensity=7\n");
    assert!(tool
        .ok(&["settings", "validate", &good])
        .contains("valid settings file"));
    let bad = write(&tool, "bad.ini", "[base]\ndensity=99\nnope=1\n");
    let run = tool.fails(&["settings", "validate", &bad], 1, "density");
    assert!(run.err.contains("nope"), "every line is reported: {run:?}");
    tool.fails(
        &["settings", "validate", &good, "--id", "x"],
        2,
        "cannot use --id",
    );
    assert!(!tool.settings().exists());
}

#[test]
fn differences_are_shown_against_three_things() {
    let tool = Tool::new();
    tool.ok(&demo(&["set", "density", "3"]));
    let changed = |args: &[&str]| -> Vec<String> {
        let (code, document) = tool.json(&demo(args));
        assert_eq!(code, 0, "{document:?}");
        let list = document.get("differences").list();
        list.iter()
            .map(|d| {
                let part = |name| d.get(name).str();
                format!("{} {} {}", part("id"), part("before"), part("after"))
            })
            .collect()
    };
    assert_eq!(changed(&["diff"]), ["density 8 3"]);
    let file = write(&tool, "other.ini", "[base]\nspeed=0\ndensity=6\n");
    assert_eq!(changed(&["diff", "--file", &file]), ["density 3 6"]);
    profile(&tool, "RongtaUSB_PORT_SN-OTHER.ini", "[base]\ndensity=5\n");
    assert_eq!(
        changed(&["diff", "--printer", "serial:OTHER"]),
        ["density 3 5"]
    );
    assert_eq!(changed(&["diff", "--printer", "SN-OTHER"]), ["density 3 5"]);
    tool.fails(
        &demo(&["diff", "--printer", "serial:NOPE"]),
        3,
        "No settings are saved",
    );
}

#[test]
fn a_copy_keeps_the_addresses_of_the_other_printer() {
    let tool = Tool::new();
    tool.ok(&demo(&["set", "density", "3", "network_ip", "10.0.0.1"]));
    // A name that no printer has must not make a new file.
    tool.fails(
        &demo(&["copy", "--to", "serial:NOPE"]),
        3,
        "No settings are saved",
    );
    assert_eq!(profiles(&tool), 1);
    let other = "RongtaUSB_PORT_SN-OTHER.ini";
    profile(&tool, other, "[communication]\nnetwork_ip=10.0.0.2\n");
    let out = tool.ok(&demo(&["copy", "--to", "serial:OTHER"]));
    assert!(out.contains(other), "{out}");
    let copied = text(&tool.settings().join(other));
    assert!(
        copied.contains("density=3") && copied.contains("network_ip=10.0.0.2"),
        "{copied}"
    );
    tool.fails(
        &demo(&["copy", "--to", "serial:DEMO0001"]),
        1,
        "printer to copy from",
    );
}

#[test]
fn a_group_is_only_sent_when_it_is_named_again() {
    let tool = Tool::new();
    tool.ok(&demo(&["set", "black_mark", "on"]));
    let run = tool.run(&demo(&["send-group", "black-mark"]));
    assert_eq!(run.code, 2, "{run:?}");
    assert!(run.err.contains("nothing was sent") && run.err.contains("--confirm black-mark"));
    // What would be sent is shown before the question.
    assert!(
        run.out.contains("bytes:") && run.out.contains("1F 1B 1F"),
        "{run:?}"
    );
    tool.fails(
        &demo(&["send-group", "black-mark", "--confirm", "paper-save"]),
        2,
        "nothing was sent",
    );
    let run = tool.run(&demo(&[
        "send-group",
        "black-mark",
        "--confirm",
        "black-mark",
    ]));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.out.contains("were sent to"), "{run:?}");
    // Never over the network.
    let network = [
        "settings",
        "send-group",
        "black-mark",
        "--confirm",
        "black-mark",
    ];
    tool.fails(
        &[&network[..], &["--host", "10.0.0.5"]].concat(),
        2,
        "cannot use --host",
    );
}

#[test]
fn the_default_profile_is_refused_where_a_printer_is_needed() {
    let tool = Tool::new();
    for args in [
        &["apply"][..],
        &["load"],
        &["set", "paper_width", "58", "--apply"],
        &["send-group", "black-mark", "--confirm", "black-mark"],
    ] {
        tool.fails(&default(args), 2, "needs a printer");
    }
    tool.fails(
        &default(&["list", "--id", "x"]),
        2,
        "--default cannot be used together",
    );
    tool.fails(
        &default(&["list", "--simulate", "ok"]),
        2,
        "--default cannot be used together",
    );
}

#[test]
fn settings_can_be_looked_up() {
    let tool = Tool::new();
    let all = tool.ok(&["settings", "describe"]);
    let one = tool.ok(&["settings", "describe", "paper_width"]);
    assert!(all.contains(&one), "{one}");
    assert!(one.contains("80") && one.contains("58"), "{one}");
    tool.fails(
        &["settings", "describe", "papre_width"],
        1,
        "unknown setting",
    );
    tool.fails(&demo(&["get", "code_page"]), 1, "queue-settings");
    assert!(!tool.settings().exists());
}

#[test]
fn a_network_printer_has_settings_of_its_own() {
    let tool = Tool::new();
    let out = tool.ok(&["settings", "set", "density", "3", "--host", "10.0.0.5"]);
    assert!(out.contains("saved settings to"), "{out}");
    assert_eq!(
        tool.ok(&["settings", "get", "density", "--host", "10.0.0.5"]),
        "3\n"
    );
    assert_eq!(
        tool.ok(&["settings", "get", "density", "--host", "10.0.0.6"]),
        "8\n"
    );
}
