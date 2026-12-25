//! Commands that set up Windows, as far as they can run without changing a
//! PC: their options, and what they say on other systems.

mod common;

use common::Tool;

#[test]
fn a_wrong_option_stops_an_installation() {
    let tool = Tool::new();
    for args in [
        &["install", "--expect-printers", "0"][..],
        &["install", "--expect-printers", "many"],
        &["install", "--include-id", "1234:5678"],
        &["identify"],
        &["identify", "Till", "--all-queues"],
        &["queue-settings", "Till", "--usb-port", "USB001"],
        &["usb-ids", "add", "0FE6"],
    ] {
        tool.fails(args, 2, "error: ");
    }
}

/// Everywhere else these commands say why they do nothing.
#[cfg(not(windows))]
#[test]
fn commands_for_windows_say_so() {
    let tool = Tool::new();
    for args in [
        &["install"][..],
        &["install", "--check-only"],
        &["uninstall", "--yes"],
        &["identify", "Till", "--yes"],
        &["monitor", "status"],
        &["queues"],
        &["queue-settings", "Till"],
        &["usb-ids"],
        &["serial-flag", "status"],
        &["driver", "list"],
        &["drivers", "list"],
    ] {
        tool.fails(args, 1, "Windows");
    }
}

#[test]
fn generated_driver_data_goes_to_one_place() {
    let tool = Tool::new();
    let file = tool.file("driver.gpd");
    let path = file.to_str().unwrap();
    let printed = tool.ok(&["driver", "gpd"]);
    tool.ok(&["driver", "gpd", "--file", path]);
    assert_eq!(common::text(&file), printed);
    assert_eq!(tool.ok(&["driver", "gpd", "--file", "-"]), printed);
    assert_eq!(tool.run(&["driver", "gpd", "--json"]).code, 2);
    let (code, document) = tool.json(&["driver", "models"]);
    assert_eq!(code, 0);
    assert!(document.get("drivers").list().len() == 4);
}
