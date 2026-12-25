//! `backup` and `restore`, and the files of `queue-settings`.

mod common;

use common::{text, Tool};

const SIMULATED: [&str; 2] = ["--simulate", "ok"];

fn simulated(tool: &Tool, args: &[&str]) -> String {
    tool.ok(&[&SIMULATED, args].concat())
}

/// A tool whose simulated printer has some settings of its own.
fn tool_with_settings() -> Tool {
    let tool = Tool::new();
    simulated(
        &tool,
        &[
            "settings",
            "set",
            "wifi_ssid",
            "myshop",
            "wifi_key",
            "secret12",
            "network_ip",
            "10.0.0.7",
            "paper_save_top",
            "on",
        ],
    );
    tool
}

#[test]
fn a_backup_brings_every_setting_back() {
    let tool = tool_with_settings();
    let file = tool.file("till.txt");
    let path = file.to_str().unwrap();
    let run = tool.run(&["--simulate", "ok", "backup", path]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(run.err.contains("wifi_key was left out"), "{run:?}");
    assert!(run.err.contains("no queue settings"), "{run:?}");
    assert!(!text(&file).contains("secret12"));

    simulated(
        &tool,
        &[
            "settings",
            "set",
            "wifi_ssid",
            "other",
            "wifi_key",
            "newer567",
            "paper_save_top",
            "off",
        ],
    );
    let restore = ["--simulate", "ok", "restore", path];
    // Nobody can answer a question here. The changes are still shown.
    let run = tool.run(&restore);
    assert_eq!(run.code, 2, "{run:?}");
    assert!(
        run.out.contains("other -> myshop") && run.err.contains("--yes"),
        "{run:?}"
    );
    let out = tool.ok(&[&restore[..], &["--dry-run"]].concat());
    assert!(out.contains("other -> myshop"), "{out}");
    let get = |id| simulated(&tool, &["settings", "get", id, "--with-secrets"]);
    assert_eq!(get("wifi_ssid").trim(), "other");

    let out = tool.ok(&[&restore[..], &["--yes"]].concat());
    assert!(out.contains("settings send-group paper-save"), "{out}");
    assert_eq!(get("wifi_ssid").trim(), "myshop");
    // The backup has no key, so the one in the profile stays.
    assert_eq!(get("wifi_key").trim(), "newer567");
    // The same address, because it is the same printer.
    assert_eq!(get("network_ip").trim(), "10.0.0.7");

    // Again there is nothing to do, so there is nothing to confirm.
    let (code, document) = tool.json(&restore);
    assert_eq!(code, 0);
    assert!(document.get("same_printer").is_true());
    assert!(document.get("changes").list().is_empty());

    simulated(&tool, &["backup", path, "--with-secrets"]);
    assert!(text(&file).contains("newer567"));
    assert!(tool
        .ok(&["settings", "validate", path])
        .contains("valid backup"));
}

/// The file would hold the defaults and look like a backup of the settings.
#[test]
fn a_backup_is_refused_when_the_settings_are_under_another_name() {
    let tool = Tool::new();
    let other = rongta_app::settings_file_name("RongtaUSB PORT:ID-5&2a5d1e1&0&1");
    std::fs::create_dir_all(tool.settings()).unwrap();
    let profile = tool.settings().join(other);
    std::fs::write(&profile, "[base]\npaper_width=58\n").unwrap();
    let file = tool.file("till.txt");
    let path = file.to_str().unwrap();
    let backup = ["--simulate", "ok", "backup", path];
    let run = tool.fails(&backup, 1, "nothing was saved");
    for command in ["settings import --id", "settings save --id \"serial:DEMO0001\""] {
        assert!(run.err.contains(command), "{run:?}");
    }
    assert!(!file.exists());

    // Either answer is enough.
    simulated(&tool, &["settings", "import", "--file", profile.to_str().unwrap()]);
    simulated(&tool, &["backup", path]);
    assert!(text(&file).contains("paper_width=58"));
    std::fs::remove_file(tool.settings().join("RongtaUSB_PORT_SN-DEMO0001.ini")).unwrap();
    simulated(&tool, &["settings", "save", "--id", "serial:DEMO0001"]);
    simulated(&tool, &["backup", path]);
    assert!(text(&file).contains("paper_width=80"));
}

#[test]
fn a_replacement_printer_keeps_its_addresses_unless_told() {
    let tool = tool_with_settings();
    let file = tool.file("old.txt");
    let path = file.to_str().unwrap();
    simulated(&tool, &["backup", path]);
    // As if it came from another printer.
    let other = text(&file)
        .replace("SN-DEMO0001", "SN-OLD1")
        .replace("ip=10.0.0.7", "ip=10.0.0.8")
        .replace("ssid=myshop", "ssid=oldshop");
    std::fs::write(&file, other).unwrap();

    let restore = ["--simulate", "ok", "restore", path, "--yes"];
    let out = tool.ok(&restore);
    assert!(out.contains("--with-addresses"), "{out}");
    let get = |id| simulated(&tool, &["settings", "get", id]);
    assert_eq!(get("wifi_ssid").trim(), "oldshop");
    assert_eq!(get("network_ip").trim(), "10.0.0.7");
    tool.ok(&[&restore[..], &["--with-addresses"]].concat());
    assert_eq!(get("network_ip").trim(), "10.0.0.8");
}

#[test]
fn an_unusable_backup_changes_nothing() {
    let tool = tool_with_settings();
    let file = tool.file("broken.txt");
    let path = file.to_str().unwrap();
    let restore = ["--simulate", "ok", "restore", path, "--yes"];
    tool.fails(&restore, 1, "cannot read");
    std::fs::write(&file, "; wrongta-backup format 1\n[base]\nno_such=1\n").unwrap();
    tool.fails(&restore, 1, "unknown setting no_such");
    simulated(&tool, &["settings", "export", "--file", path]);
    tool.fails(&restore, 1, "settings import");
    simulated(&tool, &["backup", path]);
    tool.fails(
        &["settings", "import", "--file", path],
        1,
        "wrongta-tool restore",
    );

    let settings = ["--simulate", "ok", "settings", "get", "wifi_ssid"];
    assert_eq!(tool.ok(&settings).trim(), "myshop");
    // A printer has to be there, and a simulated one has no queue.
    for args in [
        &["--simulate", "ok", "--id", "serial:X", "backup", path][..],
        &["--simulate", "ok", "backup", path, "--print-queue", "Till"],
        &["--simulate", "ok", "--json", "backup", "-"],
        &["backup", path, "--print-queue", "Till", "--no-queue"],
    ] {
        assert!([2, 3].contains(&tool.run(args).code), "{args:?}");
    }
    let printed = simulated(&tool, &["backup", "-"]);
    assert!(
        printed.starts_with("; wrongta-backup format 1"),
        "{printed}"
    );
}

#[test]
fn queue_settings_from_a_file_are_checked_before_any_queue() {
    let tool = Tool::new();
    let file = tool.file("queue.txt");
    let path = file.to_str().unwrap();
    std::fs::write(
        &file,
        "; wrongta-backup format 1\n[queue_settings]\nbuzzer=V 1\n",
    )
    .unwrap();
    tool.fails(
        &["queue-settings", "Till", "--import", path],
        1,
        "buzzer has no valid option",
    );
    std::fs::write(
        &file,
        "; wrongta-backup format 1\n[paper]\npaper_save_top=1\n",
    )
    .unwrap();
    tool.fails(
        &["queue-settings", "Till", "--import", path],
        1,
        "has no queue settings",
    );
    for args in [
        &["queue-settings", "--all-queues", "--export", path][..],
        &["queue-settings", "Till", "--export", path, "--import", path],
        &[
            "queue-settings",
            "Till",
            "--import",
            path,
            "--set",
            "buzzer=V1",
        ],
        &["queue-settings", "Till", "--export", "-", "--json"],
    ] {
        assert_eq!(tool.run(args).code, 2, "{args:?}");
    }
    // A backup of queue settings alone leaves the profile as it is.
    std::fs::write(
        &file,
        "; wrongta-backup format 1\n[queue_settings]\nbuzzer=V1\n",
    )
    .unwrap();
    let out = simulated(&tool, &["restore", path]);
    assert!(
        out.contains("no print queue") && !out.contains("settings of the printer"),
        "{out}"
    );
}
