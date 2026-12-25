//! Every page has to be usable in the smallest window and at every text size:
//! each control can be reached with the mouse wheel and none lies beyond the
//! edge.

use std::collections::HashMap;

use eframe::egui;
use egui::Role;

use super::places::Place;
use super::settings_page::Part;
use super::testing::{queue_gui, sized};
use super::{RongtaGui, Tab};
use rongta_settings::Section;

/// The smallest window (see [`super::run`]) and the one it starts with, with
/// text sizes in percent up to the largest one.
const WINDOWS: [(f32, f32, &[u32]); 2] = [
    (900.0, 560.0, &[100, 125, 150, 200, 300]),
    (1180.0, 760.0, &[100, 150, 300]),
];

/// How far one turn of the wheel goes. Smaller than any area that scrolls, so
/// that nothing is skipped.
const STEP: f32 = 60.0;

/// One control as it was drawn.
struct Control {
    id: egui::Id,
    /// On a dialog, which blocks everything below it.
    on_dialog: bool,
    /// Its name, or else what it contains.
    name: String,
    /// Whether a screen reader says what it is for.
    named: bool,
    role: Role,
    rect: egui::Rect,
    /// The part of it that is not cut off.
    seen: egui::Rect,
}

/// The widgets that `update` describes to a screen reader, with their place.
fn controls(ctx: &egui::Context, update: egui::accesskit::TreeUpdate) -> Vec<Control> {
    let nodes: HashMap<_, _> = update.nodes.into_iter().collect();
    let text = |node: &egui::accesskit::Node| {
        [node.label(), node.value(), node.placeholder()]
            .into_iter()
            .flatten()
            .find(|text| !text.is_empty())
            .unwrap_or_default()
            .to_string()
    };
    ctx.viewport(|viewport| {
        viewport
            .prev_pass
            .widgets
            .layers()
            .flat_map(|(layer, widgets)| widgets.iter().map(move |w| (layer, w)))
            .filter_map(|(layer, w)| {
                let node = nodes.get(&w.id.accesskit_id())?;
                let labels: Vec<String> = node
                    .labelled_by()
                    .iter()
                    .filter_map(|id| nodes.get(id))
                    .map(text)
                    .collect();
                let own = node.label().unwrap_or_default().chars();
                let named = own.filter(|c| c.is_alphanumeric()).count() > 1 || !labels.is_empty();
                let name = if labels.is_empty() {
                    text(node)
                } else {
                    labels.join(" ")
                };
                Some(Control {
                    id: w.id,
                    on_dialog: layer.order == egui::Order::Foreground,
                    name,
                    named,
                    role: node.role(),
                    rect: w.rect,
                    seen: w.interact_rect,
                })
            })
            .filter(|c| {
                matches!(
                    c.role,
                    Role::Label
                        | Role::Button
                        | Role::CheckBox
                        | Role::RadioButton
                        | Role::ComboBox
                        | Role::TextInput
                        | Role::PasswordInput
                        | Role::MultilineTextInput
                        | Role::Slider
                        | Role::SpinButton
                )
            })
            .collect()
    })
}

/// Draw `gui` in a window of `size` points, with the pointer at `pointer`
/// (parts of the size) and the wheel turned down by `wheel` points. Returns what is on screen.
fn draw(
    gui: &mut RongtaGui,
    ctx: &egui::Context,
    size: egui::Vec2,
    pointer: (f32, f32),
    wheel: f32,
) -> Vec<Control> {
    ctx.enable_accesskit();
    let mut update = None;
    // The wheel moves the page over several frames.
    for frame in 0..2 {
        let mut input = sized(size.x, size.y);
        input.time = Some(ctx.input(|i| i.time) + 0.1);
        let pos = egui::pos2(size.x * pointer.0, size.y * pointer.1);
        input.events.push(egui::Event::PointerMoved(pos));
        if frame == 0 && wheel > 0.0 {
            input.events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -wheel),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut output = ctx.run_ui(input, |ui| gui.draw(ui));
        output.textures_delta.clear();
        update = output.platform_output.accesskit_update;
    }
    controls(ctx, update.expect("accesskit is on"))
}

/// The controls of the page shown that cannot be reached, are cut off or lie
/// on top of each other. `labels`: texts must fit into the width as well.
fn unreachable(gui: &mut RongtaGui, size: egui::Vec2, labels: bool) -> Vec<String> {
    let ctx = egui::Context::default();
    // Name, place and whether it was seen.
    let mut found: HashMap<egui::Id, (String, bool)> = HashMap::new();
    let mut problems = Vec::new();
    let mut overlaps = std::collections::BTreeSet::new();
    // The wheel moves what is below the pointer: the page, a part of it that
    // scrolls on its own, or the printer list. A small window has the page
    // only.
    let mut pointers = vec![(0.6, 0.75)];
    if !super::frame::is_compact_size(size) {
        pointers.extend([(0.6, 0.55), (0.1, 0.55)]);
    }
    for pointer in pointers {
        let mut last = Vec::new();
        let mut still = 0;
        for _ in 0..100 {
            let wheel = if last.is_empty() { 0.0 } else { STEP };
            let mut shown = draw(gui, &ctx, size, pointer, wheel);
            if gui.confirm.is_some() {
                shown.retain(|c| c.on_dialog);
                assert!(!shown.is_empty());
            }
            let places: Vec<egui::Rect> = shown.iter().map(|c| c.rect).collect();
            for (index, a) in shown.iter().enumerate() {
                for b in &shown[index + 1..] {
                    let common = a.seen.intersect(b.seen);
                    if common.width() > 2.0 && common.height() > 2.0 {
                        overlaps.insert(format!("{:?} lies on {:?}", b.name, a.name));
                    }
                }
            }
            for c in shown {
                let is_text = c.role == Role::Label;
                if is_text && !labels {
                    continue;
                }
                let what = format!("{:?} {:?} at {:?}", c.role, c.name, c.rect);
                let wide = c.rect.min.x < -0.5 || c.rect.max.x > size.x + 0.5;
                // Half a line of it is enough to press it.
                let seen = c.seen.height() >= c.rect.height().min(10.0)
                    && c.seen.width() >= c.rect.width() - 2.0;
                let entry = found.entry(c.id).or_insert_with(|| {
                    if wide {
                        problems.push(format!("beyond the edge: {what}"));
                    }
                    (what, false)
                });
                entry.1 |= seen || wide || is_text;
            }
            // A picture that scrolls on its own takes a few turns in which no
            // control moves.
            still = if places == last { still + 1 } else { 0 };
            if still == 6 {
                break;
            }
            last = places;
        }
    }
    let never = found.into_values().filter(|(_, seen)| !seen);
    problems.extend(never.map(|(what, _)| format!("out of reach: {what}")));
    problems.extend(overlaps);
    problems
}

/// A window with everything that takes space.
fn full_gui(tag: &str) -> RongtaGui {
    let (mut gui, _) = queue_gui(
        tag,
        &[
            ("Receipt printer at the back counter", "USB001"),
            ("Receipt printer at the back counter (copy 1)", "USB001"),
            ("Kitchen", "USB003"),
        ],
    );
    gui.app.printers[0].serial_conflict = true;
    gui
}

fn check(name: &str, labels: bool, mut prepare: impl FnMut(&mut RongtaGui)) {
    let mut problems = Vec::new();
    for (width, height, text_sizes) in WINDOWS {
        for &percent in text_sizes {
            let mut gui = full_gui(&name.replace(' ', "_"));
            prepare(&mut gui);
            let size = egui::vec2(width, height) * 100.0 / percent as f32;
            for problem in unreachable(&mut gui, size, labels) {
                problems.push(format!("{width} x {height} at {percent} %: {problem}"));
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{name}: {} problems\n{}",
        problems.len(),
        problems.join("\n")
    );
}

/// Check the places that `wanted` picks, each with everything in it that
/// takes space.
fn check_places(wanted: impl Fn(Place) -> bool) {
    let places = full_gui("places").places();
    let mut checked = 0;
    for (name, place) in places.into_iter().filter(|(_, place)| wanted(*place)) {
        // Their tables scroll sideways on their own.
        let tables = [Place::Own(Tab::Dashboard), Place::Own(Tab::Windows)];
        check(&name, !tables.contains(&place), |gui| {
            gui.open(place);
            if place == Place::Own(Tab::Status) {
                gui.start_device_op("Query status", super::jobs::DeviceOp::QueryStatus);
                gui.poll_jobs();
                // It lies over the page for a moment.
                gui.toast = None;
            }
            if gui.tab == Tab::Settings {
                // Everything that adds a line to the button bar.
                gui.app.dirty = true;
                gui.text_edits
                    .insert("network_ip", ("192.0.".into(), "Invalid address.".into()));
            }
            if place == Place::QueueSettings {
                gui.queue_panel.every_user = true;
                gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V0"));
                gui.queue_panel.status = Some(("The tool failed. ".repeat(20), false));
            }
        });
        checked += 1;
    }
    assert!(checked > 0);
}

#[test]
fn every_control_of_the_windows_own_pages_can_be_reached() {
    check_places(|place| matches!(place, Place::Own(_)));
}

#[test]
fn every_control_of_the_settings_can_be_reached() {
    check_places(|place| matches!(place, Place::Settings(..) | Place::QueueSettings));
}

#[test]
fn every_control_of_the_first_listed_pages_can_be_reached() {
    check_places(|place| matches!(place, Place::Listed(0..5)));
}

#[test]
fn every_control_of_the_other_listed_pages_can_be_reached() {
    check_places(|place| matches!(place, Place::Listed(5..)));
}

#[test]
fn the_messages_above_a_page_leave_room_for_it() {
    check("messages", false, |gui| {
        gui.tab = Tab::Settings;
        gui.add_notice("Wrongta runs as another user. ".repeat(20));
        gui.report_error("The tool failed. ".repeat(100));
    });
}

/// Such a page scrolls itself in the room that is left for it.
#[test]
fn every_control_of_a_listed_page_can_be_reached() {
    for message in [false, true] {
        check("listed page", true, |gui| {
            super::page_host::tests::add_probe(gui);
            if message {
                gui.report_error("The tool failed. ".repeat(100));
            }
        });
    }
}

#[test]
fn every_button_of_a_dialog_can_be_reached() {
    for confirm in super::places::questions() {
        let name = format!("{confirm:?}");
        let name = name.split('(').next().unwrap().to_string();
        check(&name, true, |gui| {
            gui.tab = Tab::Status;
            gui.app.dirty = true;
            // Closing waits for it.
            gui.start_device_op("Print receipt 3 of 500", super::jobs::DeviceOp::Initialize);
            gui.confirm = Some(confirm.clone());
        });
    }
}

/// egui makes it up to 500 points wide, and a window of 900 x 560 has only 450
/// at 200 %.
#[test]
fn the_text_below_the_pointer_fits_into_a_small_window() {
    let mut gui = full_gui("tooltip");
    let places = gui.places();
    let codes = places.iter().find(|(name, _)| name == "Print, Codes");
    gui.open(codes.unwrap().1);
    let ctx = egui::Context::default();
    let size = egui::vec2(450.0, 280.0);
    let text = |shown: Vec<Control>, start: &str| {
        let control = shown.into_iter().find(|c| c.name.starts_with(start));
        control.map(|c| c.rect)
    };
    let mut shown = draw(&mut gui, &ctx, size, (0.0, 0.0), 0.0);
    let control = text(shown, "The data names its code sets").unwrap().center();
    // It appears when the pointer has rested for a moment.
    ctx.all_styles_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let pointer = (control.x / size.x, control.y / size.y);
    draw(&mut gui, &ctx, size, pointer, 0.0);
    shown = draw(&mut gui, &ctx, size, pointer, 0.0);
    let below = text(shown, "For data such as").expect("the text below the pointer");
    assert!(below.min.x >= 0.0 && below.max.x <= size.x, "{below:?}");
}

/// What a screen reader says about a control: a button with only a sign on it,
/// or a field with its content alone, tells nobody what it does.
#[test]
fn every_control_has_a_name() {
    let mut nameless = std::collections::BTreeSet::new();
    let mut look = |page: &str, gui: &mut RongtaGui, size: (f32, f32)| {
        let shown = draw(gui, &egui::Context::default(), size.into(), (0.6, 0.5), 0.0);
        assert!(!shown.is_empty());
        for c in shown.iter().filter(|c| c.role != Role::Label && !c.named) {
            nameless.insert(format!("{page}: {:?} {:?}", c.role, c.name));
        }
    };
    let mut gui = full_gui("names");
    gui.app.dirty = true;
    for size in [(1180.0, 4000.0), (300.0, 187.0)] {
        for (name, place) in gui.places() {
            gui.open(place);
            gui.queue_panel.every_user = true;
            look(&name, &mut gui, size);
        }
    }
    assert!(nameless.is_empty(), "{nameless:#?}");
}

/// The two forms of the frame show the same pages and printers.
#[test]
fn a_small_window_has_lists_in_place_of_the_tabs_and_the_printer_list() {
    let mut gui = full_gui("compact");
    gui.settings_section = Section::Base;
    gui.settings_part = Part::All;
    for (size, compact) in [((900.0, 560.0), false), ((300.0, 187.0), true)] {
        let ctx = egui::Context::default();
        let shown = draw(&mut gui, &ctx, size.into(), (0.6, 0.5), 0.0);
        assert_eq!(super::frame::is_compact(&ctx), compact);
        let lists = shown
            .iter()
            .filter(|c| c.role == Role::ComboBox && c.name == "Page")
            .count();
        assert_eq!(lists, usize::from(compact));
    }
}

/// In a small window the messages scroll with the page, so an error would
/// stay out of sight of the button that caused it.
#[test]
fn a_new_error_is_scrolled_into_view() {
    for size in [(300.0, 187.0), (450.0, 280.0), (900.0, 560.0)] {
        let mut gui = full_gui("new_error");
        gui.open(Place::Settings(Section::Paper, Part::All));
        let ctx = egui::Context::default();
        let turn = |gui: &mut RongtaGui, wheel: f32| {
            let mut shown = Vec::new();
            for wheel in [wheel, wheel, wheel, 0.0, 0.0, 0.0, 0.0, 0.0] {
                shown = draw(gui, &ctx, size.into(), (0.6, 0.75), wheel);
            }
            shown
        };
        // The same error again is new as well.
        for _ in 0..2 {
            turn(&mut gui, 300.0);
            gui.report_error("Feed and cut failed: the printer is off.");
            let shown = turn(&mut gui, 0.0);
            let button = shown.iter().find(|c| c.name == "Dismiss").unwrap();
            assert!(button.seen.height() > 10.0, "{size:?}: {:?}", button.rect);
        }
    }
}
