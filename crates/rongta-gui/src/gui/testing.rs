//! Fixtures and helpers shared by the tests of the window.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use eframe::egui;
use egui::Color32;

use rongta_driver::queues::QueueInfo;
use rongta_settings::{defs_in, Section};
use rongta_usb::UsbPrinter;

use super::jobs::{BackendKind, JobOutput};
use super::queue_panel::{queue_of_printer, QueueAccess, QueueOutcome, QueueView};
use super::{RongtaGui, Tab};

/// Headless demo GUI with its settings in a private folder.
pub(super) fn demo_gui(tag: &str) -> RongtaGui {
    let mut gui = RongtaGui::headless(true);
    let dir = std::env::temp_dir().join(format!("wrongta-gui-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    gui.app.settings_dir = dir;
    gui
}

/// The simulated printers behind `gui`.
pub(super) fn sim(gui: &RongtaGui) -> &rongta_app::sim::Sim {
    match &gui.backend {
        BackendKind::Demo(sim) => sim,
        BackendKind::Usb => panic!("not a demo"),
    }
}

/// The ticket models a Windows queue with one feature per known queue
/// setting and the options Windows lists for each. The settings are Paper
/// Cut, Feed after print, Buzzer, Code page, Font, Chinese mode, Left
/// margin, Alignment and White on black.
pub(super) fn real_shaped_features() -> Vec<rongta_app::queue::QueueFeature> {
    use rongta_app::queue::{QueueFeature, QueueOption};
    let option = |name: &str, label: &str| QueueOption {
        ns: "ns0000".into(),
        name: name.into(),
        label: label.into(),
    };
    Section::ALL
        .into_iter()
        .flat_map(defs_in)
        .filter(|d| d.in_queue())
        .map(|d| QueueFeature {
            id: d.id,
            ns: "ns0000".into(),
            name: d.id.into(),
            label: d.label.to_string(),
            options: vec![
                option("V0", "Off"),
                option("V1", "On"),
                option("V2", "Long beep"),
            ],
        })
        .collect()
}

pub(super) fn settings(buzzer: &str, level: u32) -> rongta_app::queue::QueueSettings {
    rongta_app::queue::QueueSettings {
        features: real_shaped_features(),
        // Every feature has a value, as on a real queue.
        selected: real_shaped_features()
            .iter()
            .map(|f| match f.id {
                "buzzer" => (f.id, buzzer.to_string()),
                "cut_mode" => (f.id, "NoCut".to_string()),
                _ => (f.id, "V0".to_string()),
            })
            .collect(),
        level,
    }
}

/// On USB001, the current user's buzzer setting is Long beep (V2),
/// and the default for all users is Off (V0).
pub(super) fn usb001_queue_view(
    default: Result<rongta_app::queue::QueueSettings, String>,
) -> QueueView {
    QueueView {
        queue: "Q".into(),
        ticket: settings("V2", 9),
        default,
        props: Ok(rongta_app::printer_props::PrinterProps {
            values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
        }),
    }
}

/// Windows print queues in memory. Every queue starts with the values of
/// [`usb001_queue_view`].
#[derive(Default)]
pub(super) struct FakeQueues {
    pub(super) queues: Mutex<Vec<QueueInfo>>,
    /// What this user's own settings and the default for everybody hold after
    /// writes: queue, for every user, setting id, option.
    pub(super) written: Mutex<Vec<(String, bool, &'static str, String)>>,
    /// The next list fails with this reason, until it is cleared.
    pub(super) list_error: Mutex<Option<String>>,
    /// Reading the settings of a queue fails with this reason.
    pub(super) read_error: Mutex<Option<String>>,
    pub(super) reads: Mutex<usize>,
}

impl QueueAccess for FakeQueues {
    fn list(&self) -> Result<Vec<QueueInfo>, String> {
        match &*self.list_error.lock().unwrap() {
            Some(e) => Err(e.clone()),
            None => Ok(self.queues.lock().unwrap().clone()),
        }
    }

    fn read(&self, queue: &str) -> Result<QueueView, String> {
        *self.reads.lock().unwrap() += 1;
        if let Some(e) = &*self.read_error.lock().unwrap() {
            return Err(e.clone());
        }
        let mut view = usb001_queue_view(Ok(settings("V0", 8)));
        view.queue = queue.to_string();
        for (name, every_user, id, option) in &*self.written.lock().unwrap() {
            if name != queue {
                continue;
            }
            let values = if rongta_app::printer_props::is_printer_property(id) {
                &mut view.props.as_mut().unwrap().values
            } else if *every_user {
                &mut view.default.as_mut().unwrap().selected
            } else {
                &mut view.ticket.selected
            };
            values.retain(|(i, _)| i != id);
            values.push((id, option.clone()));
        }
        Ok(view)
    }

    fn write(
        &self,
        queue: &str,
        edits: &[(&'static str, String)],
        every_user: bool,
    ) -> Result<(), String> {
        let mut written = self.written.lock().unwrap();
        written.extend(
            edits
                .iter()
                .map(|(id, option)| (queue.to_string(), every_user, *id, option.clone())),
        );
        Ok(())
    }
}

/// A window with the demo printers on USB ports and `queues` as the Windows
/// print queues. The first printer is selected and its queue was read.
pub(super) fn queue_gui(tag: &str, queues: &[(&str, &str)]) -> (RongtaGui, Arc<FakeQueues>) {
    let mut gui = demo_gui(tag);
    let printers = on_usb_ports(&mut gui);
    let access = Arc::new(FakeQueues::default());
    *access.queues.lock().unwrap() = queues
        .iter()
        .map(|(name, port)| rongta_queue(name, port))
        .collect();
    gui.queue_access = Some(access.clone());
    relist(&mut gui, printers);
    gui.queue_refresh();
    gui.poll_jobs();
    (gui, access)
}

/// A Refresh that finds `printers` and the queues Windows has now.
pub(super) fn relist(gui: &mut RongtaGui, printers: Vec<UsbPrinter>) {
    let queues = gui.queue_access.as_ref().unwrap().list();
    gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), queues));
    gui.poll_jobs();
}

/// What the queue tab's read of `printer`'s queue gives with `queues`
/// as Windows lists them (the job's own steps, without Windows).
pub(super) fn queue_read(printer: &UsbPrinter, queues: &[QueueInfo]) -> QueueOutcome {
    let (first, others) = queue_of_printer(queues, printer);
    let view = first.as_ref().map(|name| {
        let mut view = usb001_queue_view(Ok(settings("V0", 8)));
        view.queue = name.clone();
        Ok(view)
    });
    QueueOutcome {
        // Newer than every Refresh.
        generation: u64::MAX,
        port: printer.port_name.clone(),
        queue: Some(Ok(first)),
        others,
        queues: Some(queues.to_vec()),
        saved: None,
        view,
        message: None,
        written: Vec::new(),
    }
}

pub(super) fn draw_once(gui: &mut RongtaGui, ctx: &egui::Context, input: egui::RawInput) {
    let mut output = ctx.run_ui(input, |ui| gui.draw(ui));
    output.textures_delta.clear();
}

pub(super) fn sized(w: f32, h: f32) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(w, h),
        )),
        ..Default::default()
    }
}

/// WCAG 2.2 relative luminance of an sRGB colour.
fn luminance(c: Color32) -> f64 {
    let channel = |v: u8| {
        let s = v as f64 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

/// WCAG 2.2 contrast ratio of two colours.
pub(super) fn contrast(a: Color32, b: Color32) -> f64 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

/// One decoded texture of the software renderer below.
pub(super) struct Tex {
    w: usize,
    h: usize,
    px: Vec<Color32>,
}

/// Keep the textures egui sends (the font atlas and its updates).
#[allow(unreachable_patterns)]
fn absorb(textures: &mut HashMap<egui::TextureId, Tex>, delta: &egui::TexturesDelta) {
    for (id, deltas) in &delta.set {
        for d in deltas {
            let img = match &d.image {
                egui::ImageData::Color(img) => img.clone(),
                _ => continue,
            };
            let (w, h) = (img.width(), img.height());
            match d.pos {
                None => {
                    textures.insert(
                        *id,
                        Tex {
                            w,
                            h,
                            px: img.pixels().to_vec(),
                        },
                    );
                }
                Some([x0, y0]) => {
                    let Some(t) = textures.get_mut(id) else {
                        continue;
                    };
                    for y in 0..h {
                        for x in 0..w {
                            if x0 + x < t.w && y0 + y < t.h {
                                t.px[(y0 + y) * t.w + x0 + x] = img.pixels()[y * w + x];
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Paint egui's own meshes into a PNG: a software stand-in for the GPU
/// renderer (no multisampling), for the screenshots of the report.
pub(super) fn save_png(
    ctx: &egui::Context,
    shapes: Vec<egui::epaint::ClippedShape>,
    ppp: f32,
    size: [usize; 2],
    textures: &HashMap<egui::TextureId, Tex>,
    path: &std::path::Path,
) {
    let [cw, ch] = size;
    let mut buf = vec![[0f32; 4]; cw * ch];
    for cp in ctx.tessellate(shapes, ppp) {
        let egui::epaint::Primitive::Mesh(mesh) = cp.primitive else {
            continue;
        };
        let Some(tex) = textures.get(&mesh.texture_id) else {
            continue;
        };
        let clip = cp.clip_rect;
        let (cx0, cy0) = ((clip.min.x * ppp).max(0.0), (clip.min.y * ppp).max(0.0));
        let (cx1, cy1) = (
            (clip.max.x * ppp).min(cw as f32),
            (clip.max.y * ppp).min(ch as f32),
        );
        for tri in mesh.indices.chunks_exact(3) {
            let v = [tri[0], tri[1], tri[2]].map(|i| &mesh.vertices[i as usize]);
            let p = v.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
            let area =
                (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
            if area.abs() < 1e-6 {
                continue;
            }
            let lo = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::INFINITY, f32::min);
            let hi = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::NEG_INFINITY, f32::max);
            let x0 = lo(|q| q.0).floor().max(cx0) as usize;
            let x1 = hi(|q| q.0).ceil().min(cx1) as usize;
            let y0 = lo(|q| q.1).floor().max(cy0) as usize;
            let y1 = hi(|q| q.1).ceil().min(cy1) as usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let w0 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) / area;
                    let w1 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) / area;
                    let w2 = 1.0 - w0 - w1;
                    if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                        continue;
                    }
                    let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
                    let t = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
                    let tx = ((u * tex.w as f32) as usize).min(tex.w - 1);
                    let ty = ((t * tex.h as f32) as usize).min(tex.h - 1);
                    let texel = tex.px[ty * tex.w + tx].to_array();
                    let c = [
                        v[0].color.to_array(),
                        v[1].color.to_array(),
                        v[2].color.to_array(),
                    ];
                    let src: [f32; 4] = std::array::from_fn(|k| {
                        let vc = (w0 * c[0][k] as f32 + w1 * c[1][k] as f32 + w2 * c[2][k] as f32)
                            / 255.0;
                        vc * texel[k] as f32 / 255.0
                    });
                    let d = &mut buf[y * cw + x];
                    for k in 0..4 {
                        d[k] = src[k] + d[k] * (1.0 - src[3]);
                    }
                }
            }
        }
    }
    let bytes: Vec<u8> = buf
        .iter()
        .flat_map(|d| [d[0], d[1], d[2], 1.0].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect();
    image::RgbaImage::from_raw(cw as u32, ch as u32, bytes)
        .unwrap()
        .save(path)
        .unwrap();
}

/// One frame at w x h points, keeping egui's textures.
pub(super) fn frame(
    ctx: &egui::Context,
    gui: &mut RongtaGui,
    w: f32,
    h: f32,
    textures: &mut HashMap<egui::TextureId, Tex>,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(sized(w, h), |ui| gui.draw(ui));
    absorb(textures, &output.textures_delta);
    output.textures_delta.clear();
    output
}

pub(super) fn rongta_queue(name: &str, port: &str) -> QueueInfo {
    QueueInfo {
        name: name.into(),
        ports: port.into(),
        rongta: true,
    }
}

/// The demo printers use Windows USB ports to model two RP332s.
pub(super) fn on_usb_ports(gui: &mut RongtaGui) -> Vec<UsbPrinter> {
    let mut printers = gui.app.printers.clone();
    for (p, port) in printers.iter_mut().zip(["USB001", "USB003", "USB004"]) {
        p.usb_port = Some(port.into());
    }
    printers
}

/// The demo printers without the second one. The third one has the same serial
/// number, so it gets its name from that number only when it is alone.
pub(super) fn without_twin(demo: &[UsbPrinter]) -> Vec<UsbPrinter> {
    let mut alone = demo[2].clone();
    alone.serial_conflict = false;
    alone.id = alone.serial_id().unwrap();
    alone.port_name = alone.id.port_name();
    vec![demo[0].clone(), alone]
}

pub(super) fn logo_gui(tag: &str) -> (RongtaGui, String, PathBuf) {
    let mut gui = demo_gui(tag);
    gui.tab = Tab::Settings;
    gui.settings_section = Section::Logo;
    gui.select_printer(0);
    let port = gui.app.printers[0].port_name.clone();
    let path = gui.app.settings_dir.join("sample.png");
    std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
    image::GrayImage::new(1, 1).save(&path).unwrap();
    gui.read_logos(port.clone(), vec![path.clone()]);
    gui.poll_jobs();
    (gui, port, path)
}
