//! The real window with simulated printers, used like a person does: choose a
//! printer, open a page, press its button. What counts is what the printer
//! received.

use std::path::Path;

use eframe::egui;
use rongta_app::sim::SimState;
use rongta_escpos::decode::{decode, Kind};
use rongta_escpos::sheets::Sheet;
use rongta_settings::SettingValue;

use super::testing::{demo_gui, sim, without_twin};
use super::{RongtaGui, Tab};
use crate::pages::testing::{dropped, TestDir, User, Widget};
use crate::pages::PageAction;

struct Window {
    gui: RongtaGui,
    user: User,
}

impl Window {
    /// A window with the demo printers. The first one is selected. It is as
    /// high as the longest page, so that nothing has to be scrolled.
    fn new(tag: &str) -> Self {
        Window::with(demo_gui(tag))
    }

    fn with(gui: RongtaGui) -> Self {
        Window {
            gui,
            user: User::new(1180.0, 2400.0),
        }
    }

    fn act<T>(
        &mut self,
        act: impl FnOnce(&User, &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>) -> T,
    ) -> T {
        let gui = &mut self.gui;
        let mut frame = eframe::Frame::_new_kittest();
        act(&self.user, &mut |ui| {
            eframe::App::logic(gui, ui.ctx(), &mut frame);
            gui.draw(ui);
            Vec::new()
        })
    }

    /// The window after everything that a frame starts has ended.
    fn look(&mut self) -> Vec<Widget> {
        for _ in 0..3 {
            self.act(|user, window| user.look(window));
        }
        self.act(|user, window| user.look(window))
    }

    #[track_caller]
    fn click(&mut self, name: &str) {
        self.look();
        self.act(|user, window| user.click(name, window));
        self.look();
    }

    /// Open a tab and, if it has several, one of its pages.
    #[track_caller]
    fn open(&mut self, tab: &str, page: &str) {
        self.click(tab);
        if !page.is_empty() {
            self.click(page);
        }
    }

    #[track_caller]
    fn fill(&mut self, name: &str, text: &str) {
        self.look();
        self.act(|user, window| user.fill(name, text, window));
        self.look();
    }

    /// Press the X of the window. Returns whether the window closes.
    fn close(&mut self) -> bool {
        let mut input = super::testing::sized(1180.0, 2400.0);
        let root = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        root.events.push(egui::ViewportEvent::Close);
        let commands = self.commands(input);
        let stays = commands.contains(&egui::ViewportCommand::CancelClose);
        // A minimised window has to come up to show why.
        let comes_up = commands.contains(&egui::ViewportCommand::Minimized(false));
        assert_eq!(stays, comes_up);
        !stays
    }

    /// Draw a frame and return what it asks the window system for.
    fn commands(&mut self, input: egui::RawInput) -> Vec<egui::ViewportCommand> {
        let gui = &mut self.gui;
        let mut frame = eframe::Frame::_new_kittest();
        let mut output = self.user.ctx.run_ui(input, |ui| {
            eframe::App::logic(gui, ui.ctx(), &mut frame);
            gui.draw(ui);
        });
        output.textures_delta.clear();
        let viewports = output.viewport_output.into_values();
        viewports.flat_map(|viewport| viewport.commands).collect()
    }

    fn drop_files(&mut self, files: &[&Path]) {
        self.act(|user, window| user.frame(dropped(files), window));
        self.look();
    }

    fn shows(&mut self, text: &str) -> bool {
        self.look().iter().any(|widget| widget.name.contains(text))
    }

    /// What the printers received since the last call, with the port each
    /// write went to. Status questions are left out.
    fn printed(&mut self) -> Vec<(String, Vec<u8>)> {
        self.look();
        let sim = sim(&self.gui);
        let writes = sim.writes().into_iter().filter(|write| !write.query);
        let writes = writes.map(|write| (write.printer, write.data)).collect();
        sim.clear_writes();
        writes
    }

    /// The one print since the last call. It went to the selected printer.
    #[track_caller]
    fn print(&mut self) -> Vec<u8> {
        let mut writes = self.printed();
        assert_eq!(writes.len(), 1, "{writes:02X?}");
        let (port, data) = writes.remove(0);
        assert_eq!(port, self.port(self.gui.app.selected.unwrap()));
        data
    }

    fn port(&self, index: usize) -> String {
        self.gui.app.printers[index].port_name.clone()
    }

    fn log(&self) -> String {
        let log = self.gui.app.log.iter();
        log.map(|entry| format!("{}\n", entry.message)).collect()
    }
}

/// The settings of a printer are saved under a name made from its serial
/// number. A second printer with the same one takes that name away.
#[test]
fn saved_settings_are_offered_when_a_printer_gets_another_name() {
    let mut window = Window::new("window_renamed");
    let both = window.gui.app.printers.clone();
    let address = SettingValue::Text("192.0.2.50".into());
    window.gui.printers_read("Refresh", without_twin(&both));
    window.gui.select_printer(1);
    window
        .gui
        .edit_setting("network_ip", address.clone())
        .unwrap();
    assert!(window.gui.save_settings());
    window.open("Settings", "");
    assert!(!window.shows("Use them"));

    window.gui.printers_read("Refresh", both);
    assert_ne!(window.gui.app.settings.get("network_ip"), Some(&address));
    assert!(window.shows("other settings are shown for it"));
    window.click("Use them");
    assert_eq!(window.gui.app.settings.get("network_ip"), Some(&address));
    assert!(window.gui.app.has_unsaved_changes());
    std::fs::remove_dir_all(&window.gui.app.settings_dir).unwrap();
}

fn cuts(data: &[u8]) -> usize {
    decode(data)
        .filter(|command| matches!(command.kind, Kind::Cut { .. }))
        .count()
}

/// The texts of a print, without what stands between them.
fn text(data: &[u8]) -> String {
    let texts = decode(data).filter_map(|command| match command.kind {
        Kind::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
        _ => None,
    });
    texts.collect::<Vec<_>>().join("\n")
}

#[test]
fn every_page_prints_on_the_printer_that_was_chosen() {
    let mut window = Window::new("window_print");
    let dir = TestDir::new("window-print");
    // The second one in the list, which has a duplicate serial number.
    window.look();
    let choice = window.look().into_iter().find(|widget| {
        widget.role == egui::Role::Button && widget.name.contains("RP80 0DD4:0285\nduplicate")
    });
    window.click(&choice.unwrap().name);
    assert_eq!(window.gui.app.selected, Some(1));
    window.printed();

    window.open("Print", "Text");
    window.fill("Text to print", "Till 1");
    window.click("Bold");
    window.click("Print text");
    assert_eq!(
        window.print(),
        b"\x1B@\x1Ba\x00\x1BE\x01\x1DB\x00\x1B-\x00\x1D!\x00Till 1\n\n\n\n\x1DVB\x00\x1B@"
    );

    window.open("Print", "Codes");
    window.fill("Data", "No.42");
    window.click("Print barcode");
    let data = window.print();
    // Code 128 in the code set B of the RP332's manual.
    let code = b"\x1Dk\x49\x07{BNo.42";
    assert!(
        data.windows(code.len()).any(|part| part == code),
        "{data:02X?}"
    );
    assert_eq!(cuts(&data), 1);

    window.open("Print", "Pictures");
    let picture = dir.path().join("black.png");
    image::GrayImage::new(16, 8).save(&picture).unwrap();
    window.fill("Picture file", &picture.display().to_string());
    window.click("Open picture");
    window.click("Print picture");
    let data = window.print();
    let raster = b"\x1Dv0\x00\x02\x00\x08\x00\xFF\xFF";
    assert!(
        data.windows(raster.len()).any(|part| part == raster),
        "{data:02X?}"
    );

    window.open("Print", "Receipts");
    window.fill("shop", "Bakery");
    window.click("Print receipt");
    let data = window.print();
    assert!(text(&data).contains("Bakery") && text(&data).contains("Coffee"));
    assert_eq!(cuts(&data), 1);

    window.open("Print", "Test pages");
    window.click("Print head (64 mm)");
    window.click("Print page");
    assert_eq!(window.print(), Sheet::PrintHead.build(576));

    window.open("Print", "Paper and drawer");
    for (button, bytes) in [
        ("Feed paper", &b"\n\n\n"[..]),
        ("Cut", b"\x1DV\x01"),
        ("Open cash drawer", b"\x1Bp\x00\x19\xFF"),
        ("Beep now", b"\x1BB\x01\x02"),
    ] {
        window.click(button);
        assert_eq!(window.print(), bytes, "{button}");
    }

    window.open("Print", "Raw data");
    window.fill("Bytes in hex", "1B 40 48 69 0A");
    window.click("Send hex");
    assert_eq!(window.print(), b"\x1B@Hi\n");

    window.open("Dashboard", "");
    window.click("Feed and cut");
    assert_eq!(window.print(), b"\n\n\n\x1DV\x01");
    assert_eq!(window.gui.app.last_error, None);
}

/// The window checks the data again, but a page does not even offer it.
#[test]
fn forbidden_data_cannot_be_sent() {
    let mut window = Window::new("window_forbidden");
    window.printed();
    window.open("Print", "Raw data");
    window.fill("Bytes in hex", "1F 77 01");
    let button = |window: &mut Window| {
        let mut widgets = window.look().into_iter();
        widgets.find(|widget| widget.name == "Send hex").unwrap()
    };
    assert!(!button(&mut window).enabled);
    window.fill("Bytes in hex", "0A");
    assert!(button(&mut window).enabled);
    assert!(window.printed().is_empty());
}

#[test]
fn a_wifi_password_is_printed_but_not_logged() {
    let mut window = Window::new("window_wifi");
    window.open("Print", "Codes");
    window.click("QR code");
    window.click("What the code does");
    window.click("Join a Wi-Fi network");
    window.fill("Network name", "Guests");
    window.fill("Password", "espresso1");
    window.printed();
    window.click("Print QR code");
    let data = window.print();
    let password = b"P:espresso1;";
    assert!(data.windows(password.len()).any(|part| part == password));
    let hex: String = b"espresso1".iter().map(|b| format!("{b:02X} ")).collect();
    let log = window.log();
    assert!(log.contains("not shown, they hold a password"), "{log}");
    assert!(
        !log.contains("espresso1") && !log.contains(hex.trim()),
        "{log}"
    );
}

/// The window goes on with the receipts of a run on every other page, and
/// says so when it is to be closed.
#[test]
fn receipts_go_on_while_another_page_is_shown() {
    let mut window = Window::new("window_receipts");
    window.open("Print", "Receipts");
    window.fill("Copies", "40");
    window.click("Print 40 receipts");
    assert!(window.printed().is_empty(), "a long run asks first");
    window.act(|user, page| {
        user.click("Print now", page);
        user.click("Activity", page);
    });
    assert_eq!(window.gui.tab, Tab::Log);
    let work = window.gui.unsaved_work().join("\n");
    assert!(work.contains("of 40 receipts"), "{work}");
    for _ in 0..20 {
        window.look();
    }
    let prints = window.printed();
    assert_eq!(prints.len(), 40);
    let port = window.port(0);
    let first = &prints[0];
    assert!(prints.iter().all(|print| print == first && print.0 == port));
    assert!(window.gui.unsaved_work().is_empty());
    window.open("Print", "Receipts");
    assert!(window.shows("All 40 receipts were sent to the printer."));
}

/// One receipt follows the other, so the window would never find a moment in
/// which nothing prints.
#[test]
fn a_run_waits_while_the_window_asks_whether_to_close() {
    let mut window = Window::new("window_close_run");
    window.open("Print", "Receipts");
    window.fill("Copies", "40");
    window.click("Print 40 receipts");
    window.printed();
    window.act(|user, page| user.click("Print now", page));
    // Keep the end of the print that runs back, as if the printer were slow.
    let running = window.gui.jobs.rx.try_recv().unwrap();
    assert!(!window.close());
    assert!(window.shows("is still running. The window closes when it has finished."));
    assert_eq!(
        window.gui.jobs.blocks_closing(),
        Some(running.label.as_str())
    );
    let before = window.printed().len();
    // It ends, and no other one starts.
    window.gui.jobs.finished(&running.key);
    window.gui.page_print_ended(&running.key, true);
    let commands = window.commands(super::testing::sized(1180.0, 2400.0));
    assert!(commands.contains(&egui::ViewportCommand::Close));
    assert!(!window.close(), "the other receipts are asked about");
    assert!(window.shows(&format!("Only {before} of 40 receipts were sent")));
    assert!(window.printed().is_empty());
    // The run goes on when the window stays open.
    window.act(|user, page| user.click("Cancel", page));
    for _ in 0..20 {
        window.look();
    }
    assert_eq!(window.printed().len(), 40 - before);
    assert!(window.close());
}

/// The other tests run every job at once. Here the prints overlap with the
/// frames of the window, as they do in the program.
#[test]
fn a_run_on_other_threads_prints_every_receipt_once() {
    let mut window = Window::new("window_threads");
    window.gui.jobs = super::jobs::Jobs::new(None, false);
    window.open("Print", "Receipts");
    window.fill("Copies", "30");
    window.printed();
    window.click("Print 30 receipts");
    let start = std::time::Instant::now();
    while !window.shows("Print now") {
        assert!(start.elapsed().as_secs() < 60, "the receipts are not ready");
    }
    window.act(|user, page| user.click("Print now", page));
    window.gui.tab = Tab::Dashboard;
    while !window.gui.unsaved_work().is_empty() {
        window.commands(super::testing::sized(1180.0, 2400.0));
        assert!(start.elapsed().as_secs() < 60, "the run stands still");
    }
    assert_eq!(window.printed().len(), 30);
    assert!(window.gui.app.last_error.is_none());
}

#[test]
fn an_error_keeps_the_window_open() {
    let mut window = Window::new("window_close_error");
    window
        .gui
        .start_device_op("Print picture", super::jobs::DeviceOp::Initialize);
    let running = window.gui.jobs.rx.try_recv().unwrap();
    assert!(!window.close());
    window.gui.report_error("Print picture failed: no answer");
    window.gui.jobs.finished(&running.key);
    assert!(window
        .commands(super::testing::sized(1180.0, 2400.0))
        .is_empty());
    assert!(window.shows("Print picture failed:"));
    assert!(window.close());
}

#[test]
fn a_run_ends_with_the_first_receipt_that_fails() {
    let mut window = Window::new("window_failed");
    window.open("Print", "Receipts");
    window.fill("Copies", "3");
    window.printed();
    sim(&window.gui).fail_after(Some(10));
    window.click("Print 3 receipts");
    assert_eq!(window.printed().len(), 1);
    assert!(window.gui.app.last_error.is_some());
    assert!(window.shows("The last receipt failed."));
    assert!(window.gui.unsaved_work().is_empty());
}

#[test]
fn a_dropped_file_goes_to_the_page_that_is_shown() {
    let mut window = Window::new("window_drop");
    let dir = TestDir::new("window-drop");
    let hello = dir.file("hello.bin", b"hello\n");
    let picture = dir.path().join("black.png");
    image::GrayImage::new(16, 8).save(&picture).unwrap();
    // Every page has been shown before, so each of them could take it.
    for (_, place) in window.gui.places() {
        window.gui.open(place);
        window.look();
    }
    let toast = |window: &mut Window| window.gui.toast.take().map(|toast| toast.message);
    toast(&mut window);

    window.open("Print", "Raw data");
    window.drop_files(&[&hello]);
    assert!(window.shows("Loaded: hello.bin, 6 bytes"));
    window.open("Print", "Pictures");
    assert!(window.shows("Open a picture to see how it prints."));
    window.drop_files(&[&picture]);
    assert!(window.shows("On paper: 16 x 8 dots"));
    window.open("Print", "Raw data");
    assert!(window.shows("Loaded: hello.bin, 6 bytes"));
    assert_eq!(toast(&mut window), None);

    // Where nothing opens it, the window says so.
    window.open("Dashboard", "");
    window.drop_files(&[&picture]);
    let message = toast(&mut window).unwrap();
    assert!(message.contains("Nothing on this page"), "{message}");

    // A question of the window covers the page.
    window.open("Print", "Raw data");
    window.gui.confirm = Some(super::dialogs::Confirm::RemoveQueues);
    window.drop_files(&[&picture]);
    let message = toast(&mut window).unwrap();
    assert!(message.contains("Answer the question first"), "{message}");
    window.click("Cancel");
    assert!(window.shows("Loaded: hello.bin, 6 bytes"));
}

#[test]
fn enter_opens_the_file_whose_path_was_typed() {
    let mut window = Window::new("window_enter");
    for (clicks, field) in [
        (&["Print", "Pictures"][..], "Picture file"),
        (&["Settings", "Copy a setup"], "Setup file"),
        (
            &["Settings", "Printer settings", "Logo / firmware"],
            "Image file",
        ),
    ] {
        for name in clicks {
            window.click(name);
        }
        let name = format!("{}.png", clicks[1]);
        let missing = std::env::temp_dir().join("no-such-folder").join(&name);
        window.fill(field, &missing.display().to_string());
        assert!(!window.shows(&name), "{clicks:?}");
        window.act(|user, page| user.press_enter(page));
        // The message names the file.
        assert!(window.shows(&name), "{clicks:?}");
    }
}

#[test]
fn the_help_page_asks_the_printer_and_shows_its_answer() {
    let mut window = Window::new("window_help");
    window.open("Status and help", "Printer does not print");
    assert!(!window.shows("cover is open"));
    sim(&window.gui).set_state(SimState::CoverOpen);
    window.click("Check again");
    assert!(window.shows("cover is open"));
    // The other page shows the same answer.
    window.open("Status and help", "Printer status");
    assert!(window.shows("cover open"));
}

#[test]
fn a_support_report_is_shown_before_anything_is_saved() {
    let mut window = Window::new("window_report");
    let dir = TestDir::new("window-report");
    window.gui.files_dir = Some(dir.path().to_path_buf());
    let key = SettingValue::Text("s3cret-pass".into());
    window.gui.app.set_setting("wifi_key", key).unwrap();
    window.open("Status and help", "Support report");
    window.click("Create report");
    let widgets = window.look();
    let report = widgets
        .iter()
        .find(|widget| widget.value.contains("Version:"));
    let report = report.expect("the report").value.clone();
    assert!(!report.contains("s3cret-pass"), "{report}");
    assert_eq!(dir.files(), 0);
    window.click("Save report");
    let saved = std::fs::read_to_string(dir.path().join("wrongta-report.txt")).unwrap();
    assert_eq!(saved, report);
}

#[test]
fn a_setup_is_copied_from_one_printer_to_another() {
    let mut window = Window::new("window_setup");
    window
        .gui
        .app
        .set_setting("density", SettingValue::Number(7))
        .unwrap();
    assert!(window.gui.save_settings());
    window.open("Settings", "Copy a setup");
    window.click("Copy for another printer");
    window.gui.request_select(1);
    assert_ne!(window.gui.app.settings.get_u32("density"), 7);
    window.printed();
    window.click("Load into the printer settings");
    assert_eq!(window.gui.app.settings.get_u32("density"), 7);
    // Nothing is saved or sent before the user does it in the printer settings.
    assert!(window.gui.app.has_unsaved_changes());
    assert!(window.printed().is_empty());
    assert!(!window.gui.app.settings_path(&window.port(1)).exists());
    window.click("Open the printer settings");
    assert!(window.gui.tab == Tab::Settings && window.gui.listed_page().is_none());
    window.click("Save");
    let path = window.gui.app.settings_path(&window.port(1));
    let first = std::fs::read_to_string(&path).unwrap();
    assert!(first.contains("density=7"), "{first}");

    // Another program changes a value that the setup does not, after the
    // setup was filled in. Saving keeps it, as it does after typed changes.
    window
        .gui
        .edit_setting("density", SettingValue::Number(2))
        .unwrap();
    assert!(window.gui.save_settings());
    window.open("Settings", "Copy a setup");
    for index in [0, 1] {
        window.gui.request_select(index);
        window.look();
    }
    window.click("Load into the printer settings");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("network_port=9100", "network_port=9101"),
    )
    .unwrap();
    window.click("Open the printer settings");
    window.click("Save");
    let second = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        second,
        first.replace("network_port=9100", "network_port=9101")
    );
    let _ = std::fs::remove_dir_all(&window.gui.app.settings_dir);
}
