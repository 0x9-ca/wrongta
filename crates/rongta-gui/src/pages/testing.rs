//! Helpers for the tests of the pages.

use std::path::PathBuf;

use super::*;

/// A widget as a screen reader gets it.
#[derive(Debug, Clone)]
pub(crate) struct Widget {
    pub(crate) role: egui::Role,
    /// Its text or, for a control with a label in front, that label.
    pub(crate) name: String,
    pub(crate) value: String,
    pub(crate) rect: egui::Rect,
    pub(crate) enabled: bool,
}

/// Uses a page like a person does: finds widgets by name, clicks and
/// types. The window is as tall as needed, so nothing has to be scrolled.
pub(crate) struct User {
    pub(crate) ctx: egui::Context,
    pub(crate) size: egui::Vec2,
}

impl User {
    pub(crate) fn new(width: f32, height: f32) -> Self {
        use egui::{FontFamily, FontId, TextStyle};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // The sizes of the window (docs/ui-readability.md), larger than
        // those of egui.
        ctx.all_styles_mut(|style| {
            for (name, size) in [
                (TextStyle::Small, 12.0),
                (TextStyle::Body, 14.0),
                (TextStyle::Button, 14.0),
                (TextStyle::Heading, 20.0),
            ] {
                style
                    .text_styles
                    .insert(name, FontId::new(size, FontFamily::Proportional));
            }
            style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        });
        User {
            ctx,
            size: egui::vec2(width, height),
        }
    }

    /// Draw one frame. The actions of every pass count, because the window
    /// carries all of them out.
    pub(crate) fn frame(
        &self,
        mut input: egui::RawInput,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> (Vec<PageAction>, Vec<Widget>) {
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size));
        let mut actions = Vec::new();
        let mut output = self.ctx.run_ui(input, |ui| actions.extend(page(ui)));
        output.textures_delta.clear();
        let update = output
            .platform_output
            .accesskit_update
            .expect("accesskit is on");
        let text = |node: &egui::accesskit::Node| {
            node.label()
                .or(node.value())
                .unwrap_or_default()
                .to_string()
        };
        let widgets = update.nodes.iter().filter_map(|(_, node)| {
            // The lines inside a text are no widgets.
            let bounds = node
                .bounds()
                .filter(|_| node.role() != egui::Role::TextRun)?;
            let labels: Vec<String> = node
                .labelled_by()
                .iter()
                .filter_map(|id| update.nodes.iter().find(|(other, _)| other == id))
                .map(|(_, label)| text(label))
                .collect();
            let name = if labels.is_empty() {
                text(node)
            } else {
                labels.join(" ")
            };
            Some(Widget {
                role: node.role(),
                name,
                value: node.value().unwrap_or_default().to_string(),
                rect: egui::Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                ),
                enabled: !node.is_disabled(),
            })
        });
        // From the top down, because the update has no order.
        let mut widgets: Vec<Widget> = widgets.collect();
        widgets.sort_by(|a, b| {
            let (a, b) = (a.rect.min, b.rect.min);
            a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x))
        });
        (actions, widgets)
    }

    /// What the page shows now.
    pub(crate) fn look(
        &self,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Vec<Widget> {
        self.frame(egui::RawInput::default(), page).1
    }

    /// The control with this name; labels only if there is no control.
    pub(crate) fn find(
        &self,
        name: &str,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Option<Widget> {
        let mut widgets = self.look(page);
        widgets.retain(|w| w.name == name);
        let control = widgets.iter().position(|w| w.role != egui::Role::Label);
        (!widgets.is_empty()).then(|| widgets.remove(control.unwrap_or(0)))
    }

    /// Click the control with this name, which has to be there and on.
    pub(crate) fn click(
        &self,
        name: &str,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> Vec<PageAction> {
        let Some(widget) = self.find(name, page) else {
            let names: Vec<String> = self.look(page).into_iter().map(|w| w.name).collect();
            panic!("there is no {name:?} in {names:?}");
        };
        assert!(widget.enabled, "{name:?} is off");
        let pos = widget.rect.center();
        let window = egui::Rect::from_min_size(egui::Pos2::ZERO, self.size);
        assert!(
            window.contains(pos),
            "{name:?} is outside the window at {pos}"
        );
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut actions = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(pos)],
            vec![button(true)],
            vec![button(false)],
            vec![egui::Event::PointerGone],
        ] {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            actions.extend(self.frame(input, page).0);
        }
        actions
    }

    /// Replace the text of the field with this name.
    pub(crate) fn fill(
        &self,
        name: &str,
        text: &str,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) {
        self.click(name, page);
        let modifiers = egui::Modifiers::COMMAND;
        let select_all = egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let input = egui::RawInput {
            events: vec![select_all],
            ..Default::default()
        };
        self.frame(input, page);
        // Pasting nothing would leave the old text.
        let change = if text.is_empty() {
            egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }
        } else {
            egui::Event::Paste(text.into())
        };
        self.frame(
            egui::RawInput {
                events: vec![change],
                ..Default::default()
            },
            page,
        );
    }

    /// Open the drop-down list `name` and take `option`.
    pub(crate) fn choose(
        &self,
        name: &str,
        option: &str,
        page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) {
        self.click(name, page);
        self.click(option, page);
    }
}

/// A printer and the rest of an environment in which everything can be
/// sent.
pub(crate) struct Fixture {
    pub(crate) printer: UsbPrinter,
    pub(crate) settings: PrinterSettings,
    pub(crate) width_dots: u16,
}

impl Default for Fixture {
    fn default() -> Self {
        Fixture {
            printer: rongta_app::sim::demo_printers().swap_remove(0),
            settings: PrinterSettings::default(),
            width_dots: 576,
        }
    }
}

impl Fixture {
    pub(crate) fn env(&self) -> PageEnv<'_> {
        PageEnv {
            printer: Some(&self.printer),
            printer_name: "Demo printer",
            ready: true,
            settings: &self.settings,
            width_dots: self.width_dots,
            settings_dir: Path::new("."),
            files_dir: None,
            demo: true,
            synchronous: true,
        }
    }
}

/// The bytes of the only action, which has to be a print.
pub(crate) fn sent(actions: &[PageAction]) -> (&str, &[u8], bool) {
    match actions {
        [PageAction::Send {
            label,
            data,
            private,
        }] => (label, data, *private),
        other => panic!("expected one print, got {other:?}"),
    }
}

/// Every control of the page lies inside the width of the window at the
/// sizes the page has to work with: a wide window, an area of 620 points,
/// and that area with the text twice as large. What is below the lower
/// edge can be scrolled to, what is beside the right one cannot.
pub(crate) fn assert_nothing_is_cut_off(page: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>) {
    for width in [1100.0, 720.0, 620.0, 310.0] {
        let user = User::new(width, 560.0);
        user.look(page);
        let widgets = user.look(page);
        assert!(widgets.iter().any(|w| w.role == egui::Role::Button));
        for w in widgets {
            assert!(
                w.rect.min.x >= -0.5 && w.rect.max.x <= width + 0.5,
                "{:?} {:?} takes {:?} of {width}",
                w.role,
                w.name,
                w.rect.x_range(),
            );
        }
    }
}

/// Demo printer of a model, with the serial number `S1`.
pub(crate) fn printer(model: &str) -> UsbPrinter {
    let path = format!(r"\\?\usb#vid_0fe6&pid_811e#S1#{model}");
    let id = rongta_usb::Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};"));
    let mut printer = UsbPrinter::new(path, "S1".into(), 0x0FE6, 0x811E, Some(&id));
    printer.usb_port = Some("USB001".into());
    printer
}

/// A folder for the files of one test, deleted at its end.
pub(crate) struct TestDir(PathBuf);

impl TestDir {
    /// `tag` must be unique among the tests of the program.
    pub(crate) fn new(tag: &str) -> Self {
        let name = format!("wrongta-pages-{tag}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        TestDir(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    /// A new file in the folder.
    pub(crate) fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    /// Number of files in the folder.
    pub(crate) fn files(&self) -> usize {
        std::fs::read_dir(&self.0).unwrap().count()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A file dropped on the window.
#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        panic!("the pages use the path")
    }
}

/// The input of a frame in which `files` are dropped on the window.
pub(crate) fn dropped(files: &[&Path]) -> egui::RawInput {
    egui::RawInput {
        dropped_files: files
            .iter()
            .map(|file| std::sync::Arc::new(Dropped(file.to_path_buf())) as _)
            .collect(),
        ..Default::default()
    }
}

/// A window that shows `printer` and has nothing else to do.
pub(crate) fn env<'a>(
    printer: Option<&'a UsbPrinter>,
    settings: &'a PrinterSettings,
) -> PageEnv<'a> {
    PageEnv {
        printer,
        printer_name: printer.map_or("", |_| "Kitchen"),
        ready: printer.is_some(),
        settings,
        width_dots: 576,
        settings_dir: Path::new("unused"),
        files_dir: None,
        demo: false,
        synchronous: true,
    }
}

/// What one drawing of a page showed and asked for.
#[derive(Default)]
pub(crate) struct Shown {
    pub(crate) actions: Vec<PageAction>,
    /// Every text with its place.
    pub(crate) texts: Vec<(String, egui::Rect)>,
    /// Text put on the clipboard.
    pub(crate) copied: Vec<String>,
}

impl Shown {
    /// Part of a text, or a whole one.
    pub(crate) fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|(shown, _)| shown.contains(text))
    }

    /// A whole text, for example the one on a button.
    pub(crate) fn has_whole(&self, text: &str) -> bool {
        self.texts.iter().any(|(shown, _)| shown == text)
    }

    /// Texts that do not fit a page of this width.
    pub(crate) fn too_wide(&self, width: f32) -> Vec<&str> {
        self.texts
            .iter()
            .filter(|(_, rect)| rect.left() < 0.0 || rect.right() > width)
            .map(|(text, _)| text.as_str())
            .collect()
    }
}

/// Draw `page` once in a window of `size` and return everything it showed and
/// asked for.
pub(crate) fn show(
    ctx: &egui::Context,
    size: egui::Vec2,
    events: Vec<egui::Event>,
    mut page: impl FnMut(&mut egui::Ui) -> Vec<PageAction>,
) -> Shown {
    fn collect(shape: &egui::Shape, texts: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, texts)),
            egui::Shape::Text(text) => {
                texts.push((text.galley.text().to_string(), text.visual_bounding_rect()));
            }
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    let mut shown = Shown::default();
    // The window carries out what each pass asks for.
    let mut output = ctx.run_ui(input, |ui| shown.actions.extend(page(ui)));
    output.textures_delta.clear();
    for shape in &output.shapes {
        collect(&shape.shape, &mut shown.texts);
    }
    for command in output.platform_output.commands {
        if let egui::OutputCommand::CopyText(text) = command {
            shown.copied.push(text);
        }
    }
    shown
}

/// Click on the first text that is exactly `label`.
pub(crate) fn click(
    ctx: &egui::Context,
    size: egui::Vec2,
    label: &str,
    mut page: impl FnMut(&mut egui::Ui) -> Vec<PageAction>,
) -> Shown {
    // A dialog finds its place in the second drawing.
    show(ctx, size, Vec::new(), &mut page);
    let before = show(ctx, size, Vec::new(), &mut page);
    let (_, rect) = before
        .texts
        .iter()
        .find(|(text, _)| text == label)
        .unwrap_or_else(|| panic!("no {label:?} in {:?}", before.texts));
    let pos = rect.center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let down = vec![egui::Event::PointerMoved(pos), button(true)];
    show(ctx, size, down, &mut page);
    show(ctx, size, vec![button(false)], &mut page)
}
