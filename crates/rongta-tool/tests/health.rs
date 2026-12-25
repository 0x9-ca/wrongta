//! `check`, `doctor`, `support-report`, `jobs` and `completions`.

mod common;

use std::io::{BufRead, BufReader};
use std::process::Stdio;

use common::{text, Tool, Value};

#[test]
fn check_uses_the_exit_statuses_of_monitoring_systems() {
    let tool = Tool::new();
    for (state, code, health) in [
        ("ok", 0, "OK"),
        ("near-end", 1, "WARNING"),
        ("silent", 1, "WARNING"),
        ("paper-out", 2, "CRITICAL"),
        ("cover-open", 2, "CRITICAL"),
        ("cutter-error", 2, "CRITICAL"),
    ] {
        let run = tool.run(&["check", "--simulate", state]);
        assert_eq!(run.code, code, "{state}: {run:?}");
        assert!(
            run.out.starts_with(&format!("WRONGTA {health}: ")),
            "{run:?}"
        );
        assert_eq!(run.out.lines().count(), 1, "{run:?}");
        let (same, document) = tool.json(&["check", "--simulate", state]);
        assert_eq!(same, code);
        assert!(document.get("ok").is_true(), "the check itself worked");
        assert_eq!(document.get("health").str(), health);
    }
    // A printer that is not there is a finding, a wrong option is not.
    let gone = ["check", "--simulate", "ok", "--id", "serial:X"];
    assert_eq!(tool.run(&gone).code, 2);
    for args in [
        &["check", "--nope"][..],
        &["check", "--stuck-after", "soon"],
        &["check", "--queue", "Till"],
        &["check", "--json", "--format", "nagios", "--simulate", "ok"],
        &[
            "check",
            "--format",
            "json",
            "--output",
            "x",
            "--simulate",
            "ok",
        ],
    ] {
        assert_eq!(tool.run(args).code, 3, "{args:?}");
    }
    // A program that reads JSON gets it for a mistake too.
    let run = tool.run(&["check", "--nope", "--format", "json"]);
    let error = Value::parse(&run.out).get("error").clone();
    assert_eq!(error.get("kind").str(), "check-failed");
    assert_eq!(error.get("exit_status").number(), 3);
}

#[test]
fn check_writes_a_file_for_prometheus() {
    let tool = Tool::new();
    let file = tool.file("printer.prom");
    let path = file.to_str().unwrap();
    let args = [
        "check",
        "--simulate",
        "near-end",
        "--format",
        "prometheus",
        "--output",
        path,
    ];
    for _ in 0..2 {
        let run = tool.run(&args);
        assert_eq!((run.code, run.out.as_str()), (1, ""), "{run:?}");
    }
    let written = text(&file);
    assert!(written.contains("wrongta_printer_health{") && !written.contains('\r'));
    let missing = tool.file("missing").join("printer.prom");
    let args = [&args[..6], &[missing.to_str().unwrap()]].concat();
    assert_eq!(tool.run(&args).code, 3);
}

/// `--watch` gives one document per line and ends with its reader.
#[test]
fn a_watch_goes_on_until_nobody_reads_it() {
    let tool = Tool::new();
    let mut child = tool
        .command(&[
            "check",
            "--simulate",
            "ok",
            "--format",
            "json",
            "--watch",
            "1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    for _ in 0..2 {
        let document = Value::parse(&lines.next().unwrap().unwrap());
        assert_eq!(document.get("health").str(), "OK");
    }
    drop(lines);
    assert_eq!(child.wait().unwrap().code(), Some(0));
}

#[test]
fn doctor_explains_what_to_do() {
    let tool = Tool::new();
    let out = tool.ok(&["doctor", "--simulate", "paper-out"]);
    assert!(
        out.contains("problem: The printer is out of paper"),
        "{out}"
    );
    let (code, document) = tool.json(&["doctor", "--simulate", "cover-open"]);
    assert_eq!(code, 0);
    let finding = &document.get("printers").list()[0].get("findings").list()[0];
    assert_eq!(finding.get("code").str(), "cover-open");
    assert_eq!(finding.get("severity").str(), "problem");
    // The commands it names choose the same printer.
    let chosen = tool.ok(&[
        "doctor",
        "--simulate",
        "paper-out",
        "--id",
        "serial:DEMO0001",
    ]);
    let command =
        "wrongta-tool status --port \"RongtaUSB PORT:SN-DEMO0001\" --simulate paper-out\n";
    assert!(chosen.contains(command), "{chosen}");
    let gone = tool.ok(&["doctor", "--simulate", "ok", "--port", "nope"]);
    assert!(
        gone.contains("problem: Windows does not see the printer"),
        "{gone}"
    );
    // Nothing of this PC is mixed in.
    assert_eq!(gone.matches("problem:").count(), 1, "{gone}");
    assert!(!gone.contains("Spooler"), "{gone}");
}

/// Not on Windows, where it would ask a connected printer for its status.
#[cfg(not(windows))]
#[test]
fn a_support_report_has_no_secrets() {
    let tool = Tool::new();
    tool.ok(&[
        "settings",
        "--default",
        "set",
        "wifi_key",
        "secret12",
        "wifi_ssid",
        "myshop",
    ]);
    let out = tool.ok(&["support-report"]);
    assert!(out.starts_with("Wrongta support report"), "{out}");
    let file = tool.file("report.txt");
    tool.ok(&["support-report", "--output", file.to_str().unwrap()]);
    for report in [out, text(&file)] {
        assert!(
            !report.contains("secret12") && !report.contains("myshop"),
            "{report}"
        );
    }
}

#[test]
fn a_document_is_only_changed_in_a_named_queue() {
    let tool = Tool::new();
    for action in ["cancel", "pause", "resume", "restart"] {
        tool.fails(&["jobs", action, "5"], 2, "name the queue");
        tool.fails(&["jobs", action, "five", "Till"], 2, "invalid value");
    }
}

#[test]
fn shells_get_a_completion_script() {
    let tool = Tool::new();
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let script = tool.ok(&["completions", shell]);
        assert!(script.contains("send-group"), "{shell}");
    }
    assert_eq!(tool.run(&["completions", "bash", "--json"]).code, 2);
}
