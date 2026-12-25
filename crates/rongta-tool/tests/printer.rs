//! Choosing a printer, talking to it, and what the program prints.

mod common;

use std::process::Stdio;

use common::{Tool, Value};

#[test]
fn lists_and_shows_the_simulated_printer() {
    let tool = Tool::new();
    let list = tool.ok(&["list", "--simulate", "ok"]);
    assert_eq!(list.lines().count(), 1, "{list}");
    assert!(list.contains("--id \"serial:DEMO0001\""), "{list}");
    let ports = tool.ok(&["ports", "--simulate", "ok"]);
    assert!(ports.starts_with("RongtaUSB PORT:SN-DEMO0001  "), "{ports}");
    assert_eq!(tool.ok(&["ports", "list", "--simulate", "ok"]), ports);
    let info = tool.ok(&["info", "--simulate", "ok"]);
    assert!(info.contains("identity:      serial:DEMO0001\n"), "{info}");
    // What `list` and `ports` print is accepted.
    for selector in [
        ["--id", "serial:DEMO0001"],
        ["--port", "RongtaUSB PORT:SN-DEMO0001"],
    ] {
        let same = [&["info", "--simulate", "ok"], &selector[..]].concat();
        assert_eq!(tool.ok(&same), info);
    }
    let (code, document) = tool.json(&["list", "--simulate", "ok"]);
    assert_eq!(code, 0);
    let printer = &document.get("printers").list()[0];
    assert_eq!(printer.get("id").str(), "serial:DEMO0001");
    assert!(printer.get("queues").list().is_empty());
}

#[test]
fn exit_statuses_tell_the_failures_apart() {
    let tool = Tool::new();
    tool.fails(&["no-such-command"], 2, "Usage:");
    tool.fails(
        &["info", "--simulate", "ok", "--id", "serial:X"],
        3,
        "no printer with identity",
    );
    tool.fails(
        &["init", "--simulate", "ok", "--port", "USB001"],
        3,
        "no printer for port",
    );
    let silent = tool.fails(
        &["status", "--simulate", "silent"],
        4,
        "cannot read the printer status",
    );
    assert!(
        silent
            .err
            .contains("valid answers (registers 1-4): -- -- -- --"),
        "{silent:?}"
    );
    tool.fails(
        &["status", "--simulate", "garbage"],
        4,
        "cannot read the printer status",
    );
    tool.fails(&["send", "--simulate", "ok", "--hex", "1b4"], 1, "error: ");
    tool.fails(
        &["send", "--simulate", "ok", "--text", ""],
        1,
        "nothing to send",
    );
    // Nothing answers on this port of the own PC.
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .to_string();
    tool.fails(
        &["init", "--host", &closed, "--timeout", "2000"],
        4,
        &closed,
    );
}

#[test]
fn a_choice_the_command_cannot_use_stops_it() {
    let tool = Tool::new();
    for command in [
        &["uninstall"][..],
        &["install"],
        &["queues"],
        &["queue-settings", "Till"],
        &["usb-ids", "remove", "04B8:0202"],
        &["serial-flag", "remove"],
        &["monitor", "uninstall"],
        &["identify", "Till"],
    ] {
        for option in [["--id", "serial:X"], ["--port", "X"], ["--simulate", "ok"]] {
            tool.fails(&[command, &option].concat(), 2, "Nothing was done");
        }
    }
    tool.fails(&["list", "--host", "10.0.0.5"], 2, "cannot use --host");
    tool.fails(
        &["init", "--simulate", "ok", "--host", "10.0.0.5"],
        2,
        "cannot be used together",
    );
    tool.fails(&["init", "--simulate", "burning"], 2, "possible values");
}

#[test]
fn every_state_of_the_printer_is_reported() {
    let tool = Tool::new();
    for (state, summary, ready) in [
        ("ok", "online", true),
        ("near-end", "online, paper near end", true),
        ("paper-out", "offline, paper out", false),
        ("cover-open", "offline, cover open", false),
        ("cutter-error", "offline, cutter error", false),
    ] {
        let out = tool.ok(&["status", "--simulate", state]);
        assert!(
            out.starts_with(&format!("{summary}\nStatusReport {{")),
            "{out}"
        );
        let (code, document) = tool.json(&["status", "--simulate", state]);
        assert_eq!(code, 0);
        assert_eq!(document.get("answers").list().len(), 4);
        let status = document.get("status");
        assert_eq!(status.get("summary").str(), summary);
        assert_eq!(status.get("ready"), &Value::Bool(ready), "{state}");
    }
    let (code, document) = tool.json(&["status", "--simulate", "silent"]);
    assert_eq!(code, 4);
    assert_eq!(document.get("status"), &Value::Null);
    assert_eq!(document.get("answers").list(), [const { Value::Null }; 4]);
}

#[test]
fn data_that_changes_the_printer_needs_consent() {
    let tool = Tool::new();
    let send = |hex: &'static str, more: &[&'static str]| {
        [&["send", "--simulate", "ok", "--hex", hex], more].concat()
    };
    tool.ok(&send("1b 40 48 69 0a", &[]));
    // Never, not even with consent.
    for hex in ["1f 77 01", "48 69 0a 1f 77 01"] {
        for more in [&[][..], &["--yes"]] {
            tool.fails(&send(hex, more), 1, "forbidden command");
        }
    }
    let config = "1f 1b 1f 53 01";
    tool.fails(&send(config, &[]), 2, "Add --yes");
    let run = tool.run(&send(config, &["--yes"]));
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("changes printer settings"), "{run:?}");
}

#[test]
fn json_is_the_only_text_on_stdout() {
    let tool = Tool::new();
    let (code, document) = tool.json(&["init", "--simulate", "ok"]);
    assert_eq!(code, 0);
    assert!(document.get("ok").is_true());
    assert_eq!(document.get("bytes_sent").number(), 2);
    assert_eq!(document.get("error"), &Value::Null);
    // Errors, of the program and of the command line, give a document too.
    for (args, kind, status) in [
        (
            &["info", "--simulate", "ok", "--id", "x"][..],
            "no-such-printer",
            3,
        ),
        (&["uninstall", "--id", "x"], "usage", 2),
        (&["cut", "--feed", "999"], "usage", 2),
    ] {
        let (code, document) = tool.json(args);
        assert_eq!(code, status);
        assert_eq!(document.get("ok"), &Value::Bool(false));
        assert_eq!(document.get("error").get("kind").str(), kind);
        assert_eq!(
            document.get("error").get("exit_status").number(),
            i64::from(status)
        );
        assert!(!document.get("error").get("message").str().is_empty());
    }
}

#[test]
fn quiet_leaves_out_only_the_confirmations() {
    let tool = Tool::new();
    assert!(tool.ok(&["init", "--simulate", "ok"]).contains("simulated"));
    assert_eq!(tool.ok(&["init", "--simulate", "ok", "--quiet"]), "");
    assert!(!tool.ok(&["list", "--simulate", "ok", "-q"]).is_empty());
}

#[test]
fn a_reader_that_stops_early_is_no_error() {
    let tool = Tool::new();
    let mut child = tool
        .command(&["driver", "gpd"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Before the program has written anything, or in the middle of it.
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
}

#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_is_reported() {
    let tool = Tool::new();
    let full = std::fs::File::options()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = tool
        .command(&["driver", "models"])
        .stdout(full)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("could not be written"), "{err}");
}

#[test]
fn what_scripts_rely_on_stays() {
    let tool = Tool::new();
    let version = tool.ok(&["--version"]);
    assert_eq!(
        version.trim_end(),
        concat!("wrongta-tool ", env!("CARGO_PKG_VERSION"))
    );
    let help = tool.ok(&["--help"]);
    assert!(help.contains("Usage:") && help.contains("Wrongta Printer Tool"));
    assert!(help.contains("Exit status:"));
    assert!(tool.ok(&["driver", "models"]).contains("RP80"));
    for (paper, dpi) in [("58", "203"), ("76", "203"), ("80", "180"), ("80", "203")] {
        let gpd = tool.ok(&["driver", "gpd", "--paper", paper, "--dpi", dpi]);
        assert!(gpd.contains(&format!("WRONGTA_{paper}_{dpi}.GPD")));
    }
}
