//! Every place of the window at several sizes, and pictures of them.
//!
//! With `WRONGTA_SHOTS` set to a folder, the test saves a PNG file of each
//! place there, drawn without a window or a graphics card. Its name has the
//! window size in pixels, the text size and the place, such as
//! `900x560-150pct-print-codes.png`. That takes some minutes.

use std::collections::HashMap;
use std::path::Path;

use eframe::egui;
use rongta_app::LogEntry;

use super::jobs::{DeviceOp, JobOutput};
use super::places::Place;
use super::settings_page::HELP_MAX;
use super::testing::{demo_gui, frame, on_usb_ports, queue_read, rongta_queue, save_png, Tex};
use super::{RongtaGui, Tab};

/// Window sizes in pixels with the text sizes in percent. The settings use
/// the width of the first ones for two columns.
const LARGE: [(f32, f32, u32); 5] = [
    (1920.0, 1080.0, 100),
    (3440.0, 1440.0, 100),
    (1920.0, 1080.0, 150),
    (1031.0, 1365.0, 100),
    (1077.0, 1340.0, 100),
];

/// The smallest window and the one that opens first. The layout tests check
/// them, so they are drawn for the pictures only.
const USUAL: [(f32, f32, u32); 6] = [
    (900.0, 560.0, 100),
    (900.0, 560.0, 150),
    (900.0, 560.0, 200),
    (1180.0, 760.0, 100),
    (1180.0, 760.0, 150),
    (1180.0, 760.0, 200),
];

struct Camera<'a> {
    ctx: egui::Context,
    textures: HashMap<egui::TextureId, Tex>,
    size: (f32, f32),
    percent: u32,
    folder: Option<&'a Path>,
}

impl Camera<'_> {
    /// Draw the window until it stays the same, and save the picture.
    fn take(&mut self, gui: &mut RongtaGui, name: &str) {
        let zoom = self.percent as f32 / 100.0;
        let (w, h) = self.size;
        let mut output = None;
        for _ in 0..3 {
            gui.poll_jobs();
            let next = frame(&self.ctx, gui, w / zoom, h / zoom, &mut self.textures);
            output = Some(next);
        }
        let (Some(folder), Some(output)) = (self.folder, output) else {
            return;
        };
        let name = name.to_lowercase().replace(", ", "-");
        let name = name.replace([' ', '/'], "_");
        let file = format!("{w}x{h}-{}pct-{name}.png", self.percent);
        save_png(
            &self.ctx,
            output.shapes,
            output.pixels_per_point,
            [w as usize, h as usize],
            &self.textures,
            &folder.join(file),
        );
    }
}

#[test]
fn every_place_is_drawn_at_every_size() {
    let folder = std::env::var_os("WRONGTA_SHOTS").map(std::path::PathBuf::from);
    if let Some(folder) = &folder {
        std::fs::create_dir_all(folder).unwrap();
    }
    let usual = USUAL.iter().filter(|_| folder.is_some());
    for &(w, h, percent) in LARGE.iter().chain(usual) {
        let mut gui = demo_gui(&format!("shots-{w}x{h}-{percent}"));
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        let found = JobOutput::Enumerated(Ok(printers), Ok(queues.clone()));
        gui.finish_job("Refresh", found);
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        gui.text_size = Some(percent);
        // One entry of each kind for the colours.
        let error = LogEntry::error("Example error: the printer did not answer");
        gui.app.log.push(error);
        gui.app.log.push(LogEntry::success("Example success"));
        gui.toast = None;

        let mut camera = Camera {
            ctx: egui::Context::default(),
            textures: HashMap::new(),
            size: (w, h),
            percent,
            folder: folder.as_deref(),
        };
        for (name, place) in gui.places() {
            gui.open(place);
            gui.settings_columns = None;
            camera.take(&mut gui, &name);
            if let (Place::Settings(..), true) = (place, w > 1000.0 && h > 1000.0) {
                let (left, stacked) = gui.settings_columns.unwrap();
                assert!(!stacked, "{w} x {h}, {name}: stacked");
                assert!(
                    (400.0..=HELP_MAX + 0.5).contains(&left),
                    "{w} x {h}, {name}: help column {left}"
                );
            }
        }

        // A printer with a duplicate serial number selected: its amber
        // warning line on the selection fill.
        gui.request_select(1);
        gui.open(Place::Own(Tab::Dashboard));
        camera.take(&mut gui, "Dashboard, duplicate serial number");
        gui.request_select(0);

        // Right after a save for every user the outcome shows once, in the
        // status line and in no toast.
        gui.open(Place::QueueSettings);
        gui.toast = None;
        gui.finish_queue_job(queue_read(&printer, &queues));
        let mut saved = queue_read(&printer, &queues);
        saved.saved = Some("BackCounter".into());
        let message = "Saved the settings of BackCounter for every user (read back from the \
                       queue's default)";
        saved.message = Some((message.into(), true));
        gui.finish_queue_job(saved);
        camera.take(&mut gui, "Settings, Windows queue settings, saved");
        assert!(gui.toast.is_none(), "{w} x {h}: a toast repeats the save");
    }
}
