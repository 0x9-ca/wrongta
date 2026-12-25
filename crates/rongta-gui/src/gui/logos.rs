//! The logos stored in the printer.

use std::path::PathBuf;

use eframe::egui;

use rongta_app::sim::{demo_printers, Sim};
use rongta_app::StoredLogoError;
use rongta_image::stored_logos;
use rongta_image::stored_logos::{LogoList, OtherCopies};
use rongta_image::ImageOptions;
use rongta_settings::Section;
use rongta_usb::UsbPrinter;

use super::demo::FIRST_STATE;
use super::frame::in_row;
use super::jobs::{BackendKind, DeviceOp, JobKey, JobOutput};
use super::style::ERROR;
use super::{RongtaGui, Tab};
use crate::pages::files::{dropped_files, full_path, typed_path};

const DROP_LIMIT: usize = 16;

#[derive(Clone, Default)]
pub(super) struct LogoDraft {
    pub(super) list: LogoList,
    pub(super) dirty: bool,
    pub(super) uncertain: bool,
    pub(super) load_error: Option<String>,
    pub(super) file_error: Option<String>,
    pub(super) previews: Vec<LogoPreview>,
    pub(super) writing: Option<(JobKey, LogoAction)>,
    /// Copies under the other name of this printer, when it has none under
    /// its current one.
    pub(super) other: Option<OtherCopies>,
}

impl LogoDraft {
    /// Whether the draft holds more than the copies saved on this PC: changes,
    /// an unknown state of the printer, or a list that could not be saved.
    pub(super) fn has_own_content(&self) -> bool {
        self.dirty || self.uncertain || self.writing.is_some() || self.file_error.is_some()
    }

    fn can_retry_load(&self) -> bool {
        self.load_error.is_some()
            && self.writing.is_none()
            && (!self.dirty || self.list.entries().is_empty())
    }
}

#[derive(Clone)]
pub(super) struct LogoPreview {
    size: [usize; 2],
    tiles: Vec<egui::TextureHandle>,
}

impl LogoPreview {
    fn new(ctx: &egui::Context, entry: &stored_logos::Entry) -> Self {
        let image = preview_image(entry);
        let [w, h] = image.resolution();
        let side = ctx.input(|input| input.max_texture_side).clamp(1, h);
        let tiles = image
            .pixels()
            .chunks(w * side)
            .map(|rows| {
                let tile = egui::ColorImage::new([w, rows.len() / w], rows.to_vec());
                ctx.load_texture("Stored logo", tile, egui::TextureOptions::NEAREST)
            })
            .collect();
        Self {
            size: [w, h],
            tiles,
        }
    }
}

pub(super) struct LogoAttempt {
    pub(super) change: LogoChange,
    pub(super) failure: Option<StoredLogoError>,
}

pub(super) enum LogoChange {
    Upload(LogoList),
    Clear,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LogoAction {
    Upload,
    Clear,
}

pub(super) struct LogoConfirmation {
    printer: UsbPrinter,
    action: LogoAction,
    list: LogoList,
}

fn preview_image(entry: &stored_logos::Entry) -> egui::ColorImage {
    let stride = usize::from(entry.width_bytes);
    let height = (entry.rows.len() / stride).next_multiple_of(8);
    let pixels = entry
        .rows
        .iter()
        .flat_map(|byte| (0..8).map(move |bit| if byte & (0x80 >> bit) == 0 { 255 } else { 0 }));
    let width = stride * 8;
    egui::ColorImage::from_gray_iter(
        [width, height],
        pixels.chain(std::iter::repeat(255)).take(width * height),
    )
}

/// What was pressed in the list of logos.
enum RowAction {
    Edited,
    /// Print the logo in this slot of the printer.
    Print(u32),
}

/// Why stored logos are off (see [`user_files_blocked`]). An upload without
/// its copies would leave an outdated list.
///
/// [`user_files_blocked`]: rongta_app::elevate::user_files_blocked
const LOGOS_BLOCKED: &str = "Wrongta is running as administrator, so it cannot upload or clear logos. The copies are kept in a folder that other programs of this user can change. Close Wrongta and start it normally to manage stored logos.";

impl RongtaGui {
    pub(super) fn prepare_logo_check(&mut self) -> Result<LogoConfirmation, String> {
        if self.app.printers.is_empty() {
            self.app.printers = demo_printers();
            self.backend = BackendKind::Demo(Sim::new(FIRST_STATE));
        }
        if self.app.selected_printer().is_none() {
            self.app.selected = Some(0);
        }
        let printer = self
            .app
            .selected_printer()
            .ok_or("Select a printer first.")?;
        let draft = LogoDraft {
            list: LogoList::from_raster("sample.png", 1, vec![0xff; 8])?,
            dirty: true,
            ..Default::default()
        };
        let confirmation = LogoConfirmation {
            printer: printer.clone(),
            action: LogoAction::Upload,
            list: draft.list.clone(),
        };
        self.logo_drafts.insert(printer.port_name.clone(), draft);
        Ok(confirmation)
    }

    /// Forget the lists that only repeat the copies saved on this PC. Another
    /// window can have replaced those, so they are read again when shown.
    pub(super) fn drop_read_only_logo_drafts(&mut self) {
        let jobs = &self.jobs;
        self.logo_drafts.retain(|port, draft| {
            draft.has_own_content() || jobs.is_running(&JobKey::LogoFiles(port.clone()))
        });
    }

    pub(super) fn read_logos(&mut self, port: String, paths: Vec<PathBuf>) {
        self.pending_logo = None;
        let width = u32::from(self.width_dots());
        if self.jobs.is_running(&JobKey::LogoFiles(port.clone())) {
            if let std::collections::hash_map::Entry::Vacant(slot) = self.queued_drops.entry(port) {
                slot.insert((paths, width));
            } else {
                self.toast(
                    "Wait for the queued images to load before dropping more files.",
                    false,
                );
            }
            return;
        }
        self.start_logo_read(port, paths, width);
    }

    /// Add the images `paths`, at most `width` dots wide, to the logos of
    /// `port`. Without paths only the saved logos are loaded.
    pub(super) fn start_logo_read(&mut self, port: String, paths: Vec<PathBuf>, width: u32) {
        let dir = self.app.settings_dir.clone();
        let printers = &self.app.printers;
        let printer = printers.iter().find(|p| p.port_name == port).cloned();
        let previous = self.logo_drafts.get(&port).cloned();
        let uncertain = previous.as_ref().is_some_and(|draft| draft.uncertain);
        let previous = previous.filter(|draft| !paths.is_empty() || !draft.can_retry_load());
        let key = JobKey::LogoFiles(port.clone());
        let result = self.jobs.start(key.clone(), "Reading logos", move || {
            let mut draft = previous.unwrap_or_else(|| match stored_logos::load(&dir, &port) {
                Ok(list) => LogoDraft {
                    list,
                    ..Default::default()
                },
                Err(e) => LogoDraft {
                    load_error: Some(format!("Wrongta could not load the saved logos. {e}")),
                    ..Default::default()
                },
            });
            draft.uncertain = uncertain;
            if draft.list.entries().is_empty() && draft.load_error.is_none() {
                draft.other = printer.and_then(|p| stored_logos::other_identity_copies(&dir, &p));
            }
            let mut errors = Vec::new();
            for path in paths.into_iter().take(DROP_LIMIT) {
                if !path.is_file() {
                    errors.push(format!(
                        "{} is not a readable image file. Choose a {} file.",
                        path.display(),
                        rongta_image::logo::SUPPORTED_FORMATS
                    ));
                    continue;
                }
                let result = path
                    .to_str()
                    .ok_or_else(|| "The image path contains invalid text.".to_owned())
                    .and_then(|path| draft.list.add_with(path, &ImageOptions::for_dots(width)));
                match result {
                    Ok(()) => draft.dirty = true,
                    Err(e) => errors.push(e),
                }
            }
            JobOutput::LogoFiles(port, draft, errors)
        });
        if let Err(e) = result {
            self.job_failed(&key, e);
        }
    }

    pub(super) fn finish_logos(
        &mut self,
        printer: UsbPrinter,
        attempt: LogoAttempt,
        storage_error: Option<String>,
    ) {
        // The printer can have got another name since, and its draft with it.
        let key = JobKey::device(&printer);
        let port = self
            .logo_drafts
            .iter()
            .find(|(_, draft)| draft.writing.as_ref().is_some_and(|(job, _)| *job == key))
            .map_or_else(|| printer.port_name.clone(), |(port, _)| port.clone());
        let selected = self.app.selected_printer();
        let prefix = if selected.is_some_and(|p| p.port_name == port) {
            String::new()
        } else {
            format!("This result is for {}. ", self.printer_name(&printer))
        };
        let draft = self.logo_drafts.entry(port).or_default();
        draft.writing = None;
        if let Some(error) = attempt.failure {
            let possibly_sent = !matches!(error, StoredLogoError::NotSent(_));
            let (action, command) = match attempt.change {
                LogoChange::Upload(_) => {
                    draft.dirty |= possibly_sent;
                    ("upload", "logo upload")
                }
                LogoChange::Clear => ("clear operation", "clear command"),
            };
            draft.uncertain |= possibly_sent;
            let message = match error {
                StoredLogoError::Unconfirmed(_) => format!("The {command} was not confirmed."),
                StoredLogoError::MayHaveSent(_) => format!("The logo {action} failed and the printer's contents are unknown."),
                StoredLogoError::NotSent(_) => format!("The logo {action} failed, and the printer's stored logos are unchanged by this attempt."),
            };
            self.report_error(format!("{prefix}{message} {error}"));
            return;
        }
        draft.uncertain = false;
        let (message, failure) = match attempt.change {
            LogoChange::Upload(list) => {
                draft.dirty = draft.list != list;
                (
                    "The printer accepted the data. Wrongta cannot confirm the result, so print a stored logo to check it.",
                    "save the uploaded logos",
                )
            }
            LogoChange::Clear => {
                *draft = LogoDraft::default();
                (
                    "The printer accepted the data for the clear command. Wrongta cannot confirm the result.",
                    "remove the saved logos",
                )
            }
        };
        draft.load_error = None;
        draft.file_error = storage_error.map(|e| format!("Wrongta could not {failure}. {e}"));
        if let Some(e) = draft.file_error.clone() {
            self.report_error(format!("{prefix}{message} {e}"));
        } else {
            self.report_success(format!("{prefix}{message}"));
        }
    }

    /// Take over the copies of `other` for the printer `port`. Nobody knows
    /// whether this printer holds them, so they count as not uploaded.
    fn read_other_logos(&mut self, port: String, other: OtherCopies) {
        let dir = self.app.settings_dir.clone();
        let key = JobKey::LogoFiles(port.clone());
        let result = self.jobs.start(key.clone(), "Reading logos", move || {
            let mut draft = LogoDraft::default();
            let mut errors = Vec::new();
            match stored_logos::load(&dir, &other.port_name) {
                Ok(list) => {
                    draft.dirty = !list.entries().is_empty();
                    draft.list = list;
                }
                Err(e) => {
                    errors.push(format!("Wrongta could not load the saved logos. {e}"));
                    draft.other = Some(other);
                }
            }
            JobOutput::LogoFiles(port, draft, errors)
        });
        if let Err(e) = result {
            self.job_failed(&key, e);
        }
    }

    fn confirm_logos(&mut self) {
        let Some(armed) = self.pending_logo.take() else {
            return;
        };
        if self.logos_blocked
            || self.tab != Tab::Settings
            || self.settings_queue_tab
            || self.settings_section != Section::Logo
            || !self.device_ready()
            || self.app.selected_printer() != Some(&armed.printer)
        {
            return;
        }
        let key = JobKey::device(&armed.printer);
        let port = armed.printer.port_name;
        if self.jobs.is_running(&JobKey::LogoFiles(port.clone()))
            || !self
                .logo_drafts
                .get(&port)
                .is_some_and(|draft| draft.writing.is_none() && draft.list == armed.list)
        {
            return;
        }
        let (label, op) = match armed.action {
            LogoAction::Upload if armed.list.check_limits().is_ok() => {
                ("Upload logos", DeviceOp::UploadLogos(armed.list))
            }
            LogoAction::Clear => ("Clear logos", DeviceOp::ClearLogos),
            LogoAction::Upload => return,
        };
        self.start_device_op(label, op);
        if self.jobs.is_running(&key) {
            self.logo_drafts.entry(port).or_default().writing = Some((key, armed.action));
        }
    }

    /// The logos of the list with their buttons.
    fn logo_rows(ui: &mut egui::Ui, draft: &mut LogoDraft, enabled: bool) -> Option<RowAction> {
        let uploaded = !draft.dirty && !draft.uncertain;
        let mut print = None;
        let count = draft.list.entries().len();
        let mut edit = None;
        for (i, entry) in draft.list.entries().iter().enumerate() {
            if i == draft.previews.len() {
                draft.previews.push(LogoPreview::new(ui.ctx(), entry));
            }
            let preview = &draft.previews[i];
            let [w, h] = preview.size;
            let slot = i + 1;
            ui.label(format!("Slot {slot}   {}   {w} x {h} dots", entry.name));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(enabled && uploaded, egui::Button::new("Print"))
                    .accessible_name(format!("Print logo {slot}"))
                    .on_hover_text("Prints this logo from the printer's memory, then cuts")
                    .on_disabled_hover_text(if uploaded {
                        "Wait until the printer is no longer busy"
                    } else {
                        "Upload the list first: this prints what the printer holds"
                    })
                    .clicked()
                {
                    print = Some(slot as u32);
                }
                if ui
                    .add_enabled(enabled && i > 0, egui::Button::new("Up"))
                    .accessible_name(format!("Move logo {slot} up"))
                    .clicked()
                {
                    edit = Some((i, LogoList::move_up as fn(&mut LogoList, usize)));
                }
                if ui
                    .add_enabled(enabled && i + 1 < count, egui::Button::new("Down"))
                    .accessible_name(format!("Move logo {slot} down"))
                    .clicked()
                {
                    edit = Some((i, LogoList::move_down));
                }
                if ui
                    .add_enabled(enabled, egui::Button::new("Remove"))
                    .accessible_name(format!("Remove logo {slot}"))
                    .clicked()
                {
                    edit = Some((i, LogoList::remove));
                }
            });
            egui::ScrollArea::both()
                .id_salt(("logo", i))
                .max_height(160.0)
                .min_scrolled_height(8.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for texture in &preview.tiles {
                        ui.image(texture);
                    }
                });
        }
        if let Some((i, apply)) = edit {
            apply(&mut draft.list, i);
            draft.previews.clear();
            draft.dirty = true;
            return Some(RowAction::Edited);
        }
        print.map(RowAction::Print)
    }

    pub(super) fn stored_logos_ui(&mut self, ui: &mut egui::Ui) {
        ui.strong("Stored logos");
        if self.logos_blocked {
            self.pending_logo = None;
            ui.ctx().input_mut(|input| input.raw.dropped_files.clear());
            ui.label(LOGOS_BLOCKED);
            return;
        }
        let printer = self.app.selected_printer().cloned();
        let port = printer
            .as_ref()
            .map(|p| p.port_name.clone())
            .unwrap_or_default();
        let reading = self.jobs.is_running(&JobKey::LogoFiles(port.clone()));
        let idle = self.device_ready()
            && !self
                .logo_drafts
                .get(&port)
                .is_some_and(|draft| draft.writing.is_some());
        let ready = idle && !reading;
        let mut paths = dropped_files(ui.ctx());
        if paths.len() > DROP_LIMIT {
            paths.truncate(DROP_LIMIT);
            self.toast(
                format!("Wrongta handles only the first {DROP_LIMIT} files in each drop."),
                false,
            );
        }
        ui.horizontal_wrapped(|ui| {
            let label = ui.label("Image file");
            let enter = in_row(ui, 280.0, |ui, width| {
                let field = ui
                    .add(
                        egui::TextEdit::singleline(&mut self.logo_path)
                            .desired_width(width)
                            .hint_text("Enter a path or drop files here."),
                    )
                    .labelled_by(label.id);
                field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
            });
            let can_add = ready && !typed_path(&self.logo_path).is_empty();
            let add = ui.add_enabled(can_add, egui::Button::new("Add image"));
            if can_add && (add.clicked() || enter) {
                match full_path(&self.logo_path, self.files_dir.as_deref()) {
                    Ok(path) => paths.push(path),
                    Err(e) => self.report_error(e),
                }
            }
        });
        ui.label(format!(
            "An image wider than the paper is made smaller, to {} dots.",
            self.width_dots()
        ));
        if !paths.is_empty() && !idle {
            self.toast("Select an idle printer before dropping image files.", false);
            paths.clear();
        }
        let loading = reading
            || (printer.is_some() && (!self.logo_drafts.contains_key(&port) || !paths.is_empty()));
        if loading && (!reading || !paths.is_empty()) {
            self.read_logos(port.clone(), paths);
        }
        let enabled = ready && !loading;
        let mut empty = LogoDraft::default();
        let draft = self.logo_drafts.get_mut(&port).unwrap_or(&mut empty);
        if loading {
            ui.label("Wrongta is reading the logos.");
        }
        if let Some(error) = &draft.load_error {
            let retry = ui
                .horizontal_wrapped(|ui| {
                    ui.colored_label(ERROR, error);
                    ui.add_enabled(
                        enabled && draft.can_retry_load(),
                        egui::Button::new("Read again"),
                    )
                    .clicked()
                })
                .inner;
            if draft.dirty && !draft.list.entries().is_empty() {
                ui.label("Reading again is disabled because it would discard your changes.");
            }
            if retry {
                self.read_logos(port, Vec::new());
                return;
            }
        }
        if let Some(error) = &draft.file_error {
            ui.colored_label(ERROR, error);
        }
        if draft.writing.is_some() {
            ui.label("Wrongta is waiting for the printer to finish storing the logos.");
        } else if draft.uncertain {
            ui.colored_label(
                ERROR,
                "A previous logo operation did not finish or was not confirmed, so the printer's contents are unknown. \
                 If it was interrupted, switch the printer off and on before anything is printed.",
            );
        }
        if draft.dirty && !draft.uncertain {
            ui.label("These changes have not been uploaded yet.");
        } else if !draft.uncertain && !draft.list.entries().is_empty() && draft.file_error.is_none()
        {
            ui.label(
                "This list was saved after an earlier upload. The printer may hold other logos if a later upload or clear did not finish, or if another program changed them.",
            );
        }
        if let Some(other) = draft
            .other
            .clone()
            .filter(|_| !draft.has_own_content() && draft.list.entries().is_empty())
        {
            ui.label(format!(
                "There are logos saved for this printer under its other name, in {}. They can \
                 also belong to another printer with the same serial number.",
                other.folder.display()
            ));
            if ui
                .add_enabled(enabled, egui::Button::new("Show these logos"))
                .clicked()
            {
                self.read_other_logos(port, other);
                return;
            }
        }
        match Self::logo_rows(ui, draft, enabled) {
            Some(RowAction::Edited) => self.pending_logo = None,
            Some(RowAction::Print(slot)) => {
                self.start_device_op("Print stored logo", DeviceOp::PrintStoredLogo(slot));
                return;
            }
            None => {}
        }
        let limits = draft.list.check_limits();
        if !loading {
            if let Err(reason) = &limits {
                ui.label(reason);
            }
        }
        let mut confirm = false;
        let mut requested = None;
        ui.horizontal_wrapped(|ui| {
            for (label, action, valid) in [
                ("Upload to printer", LogoAction::Upload, limits.is_ok()),
                ("Clear all logos", LogoAction::Clear, true),
            ] {
                if ui
                    .add_enabled(enabled && valid, egui::Button::new(label))
                    .clicked()
                {
                    requested = Some(action);
                }
            }
        });
        if let Some(action) = requested {
            self.pending_logo = printer.map(|printer| LogoConfirmation {
                printer,
                action,
                list: draft.list.clone(),
            });
            ui.ctx().request_repaint();
            return;
        }
        if let Some(armed) = &self.pending_logo {
            ui.label(match armed.action {
                LogoAction::Upload => "Confirm the upload of this list.",
                LogoAction::Clear => "Confirm clearing all logos. Clearing also empties this list and deletes the copies saved on this PC.",
            });
            ui.label(format!(
                "{} Keep the printer switched on and Wrongta open until the operation finishes.",
                stored_logos::change_warning("the printer")
            ));
            ui.horizontal_wrapped(|ui| {
                confirm = ui
                    .add_enabled(enabled, egui::Button::new("Confirm"))
                    .clicked();
                if ui.button("Cancel").clicked() {
                    self.pending_logo = None;
                }
            });
        }
        // A close request can arrive in the same frame as confirmation.
        if confirm && !ui.ctx().input(|input| input.viewport().close_requested()) {
            self.confirm_logos();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::dialogs::Confirm;
    use super::super::jobs::run_device_op;
    use super::super::testing::{draw_once, logo_gui, sim, sized, without_twin};
    use super::*;
    use crate::pages::testing::dropped;
    use egui::Color32;
    use rongta_settings::SettingValue;

    #[test]
    fn logo_check_selects_the_first_available_printer_in_memory() {
        for count in [0, 1, 3] {
            let mut gui = RongtaGui::headless(true);
            gui.app.printers.reverse();
            gui.app.printers.truncate(count);
            assert_eq!(gui.app.printers.len(), count);
            gui.app.selected = None;
            let expected = if count == 0 {
                demo_printers()
            } else {
                gui.app.printers.clone()
            };
            let sample = gui.prepare_logo_check().unwrap();
            assert_eq!(gui.app.printers, expected);
            assert_eq!(gui.app.selected, Some(0));
            assert_eq!(sample.printer, expected[0]);
            assert!(gui.logo_drafts[&sample.printer.port_name].list == sample.list);
            assert!(gui.jobs.is_idle());
        }
    }

    fn arm_logo(gui: &mut RongtaGui, action: LogoAction) {
        let printer = gui.app.selected_printer().unwrap().clone();
        let list = gui.logo_drafts[&printer.port_name].list.clone();
        gui.pending_logo = Some(LogoConfirmation {
            printer,
            action,
            list,
        });
    }

    fn logo_text(gui: &mut RongtaGui, ctx: &egui::Context) -> String {
        let mut output = ctx.run_ui(sized(1200., 1000.), |ui| gui.stored_logos_ui(ui));
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn an_elevated_gui_leaves_the_logo_copies_alone() {
        let (mut gui, port, _) = logo_gui("elevated_logos");
        let list = gui.logo_drafts[&port].list.clone();
        stored_logos::save(&gui.app.settings_dir, &port, &list).unwrap();
        // Opening the store would delete this leftover of an interrupted save.
        let saved = std::fs::read_dir(gui.app.settings_dir.join("logos"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_dir())
            .unwrap();
        let staging = PathBuf::from(format!("{}._new", saved.display()));
        std::fs::create_dir(&staging).unwrap();
        let folders = || {
            let mut names: Vec<_> = std::fs::read_dir(staging.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let before = folders();
        gui.logos_blocked = true;
        gui.logo_drafts.clear();
        let text = logo_text(&mut gui, &egui::Context::default());
        assert!(text.contains("running as administrator"), "{text}");
        assert!(!text.contains("Upload to printer"), "{text}");
        assert!(gui.logo_drafts.is_empty() && gui.jobs.is_idle());

        gui.logo_drafts.insert(
            port.clone(),
            LogoDraft {
                list,
                ..Default::default()
            },
        );
        for action in [LogoAction::Upload, LogoAction::Clear] {
            arm_logo(&mut gui, action);
            gui.confirm_logos();
            assert!(gui.jobs.is_idle() && gui.logo_drafts[&port].writing.is_none());
        }
        assert_eq!(folders(), before);
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn closing_in_the_confirmation_frame_prevents_a_logo_write() {
        let (mut gui, port, _) = logo_gui("close_confirm");
        let ctx = egui::Context::default();
        arm_logo(&mut gui, LogoAction::Upload);
        let mut output = ctx.run_ui(sized(1200., 1000.), |ui| gui.stored_logos_ui(ui));
        output.textures_delta.clear();
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Confirm" => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap();

        for closing in [true, false] {
            for pressed in [true, false] {
                let mut input = sized(1200., 1000.);
                input.events.push(egui::Event::PointerMoved(pos));
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                if closing && !pressed {
                    let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                    viewport.events.push(egui::ViewportEvent::Close);
                }
                let mut output = ctx.run_ui(input, |ui| gui.stored_logos_ui(ui));
                output.textures_delta.clear();
            }
            assert_eq!(gui.jobs.is_idle(), closing);
            assert_eq!(gui.logo_drafts[&port].writing.is_none(), closing);
        }
        gui.poll_jobs();
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    /// Whether the button of the first logo with this name can be pressed.
    fn row_button(gui: &mut RongtaGui, name: &str) -> bool {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(sized(1180.0, 4000.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        let mut nodes = update.nodes.iter().map(|(_, node)| node);
        let button = nodes.find(|node| node.label() == Some(name));
        !button.expect("the button is there").is_disabled()
    }

    #[test]
    fn a_logo_is_printed_from_its_row_only_when_the_printer_holds_it() {
        let (mut gui, port, _) = logo_gui("logo_print_row");
        assert!(!row_button(&mut gui, "Print logo 1"));
        assert!(row_button(&mut gui, "Remove logo 1"));
        gui.logo_drafts.get_mut(&port).unwrap().dirty = false;
        assert!(row_button(&mut gui, "Print logo 1"));
        gui.logo_drafts.get_mut(&port).unwrap().uncertain = true;
        assert!(!row_button(&mut gui, "Print logo 1"));
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logos_under_the_other_name_of_a_printer_are_offered() {
        let (mut gui, first, _) = logo_gui("logo_other_name");
        // The demo's second printer shares its serial number, so that it is
        // named after its USB port.
        let printer = gui.app.printers[1].clone();
        let other = printer.serial_id().unwrap().port_name();
        assert_ne!(other, printer.port_name);
        let list = gui.logo_drafts[&first].list.clone();
        stored_logos::save(&gui.app.settings_dir, &other, &list).unwrap();
        gui.select_printer(1);
        gui.read_logos(printer.port_name.clone(), Vec::new());
        gui.poll_jobs();
        let copies = gui.logo_drafts[&printer.port_name].other.clone().unwrap();
        assert_eq!(copies.port_name, other);
        assert!(row_button(&mut gui, "Show these logos"));
        gui.read_other_logos(printer.port_name.clone(), copies);
        gui.poll_jobs();
        let draft = &gui.logo_drafts[&printer.port_name];
        assert_eq!(draft.list.entries().len(), 1);
        assert!(draft.dirty && draft.other.is_none());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn closing_waits_for_logo_writes_on_any_printer() {
        let (mut gui, port, _) = logo_gui("close_logos");
        let list = gui.logo_drafts[&port].list.clone();
        let ctx = egui::Context::default();
        for op in [
            Some(DeviceOp::UploadLogos(list)),
            Some(DeviceOp::ClearLogos),
            None,
        ] {
            gui.select_printer(0);
            let running = op.is_some();
            if let Some(op) = op {
                gui.start_device_op("Upload logos", op);
                // Hold the result back, as if the thread had not finished.
                while gui.jobs.rx.try_recv().is_ok() {}
            }
            gui.select_printer(1);
            gui.tab = Tab::Dashboard;
            let mut input = sized(900., 560.);
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.minimized = Some(true);
            viewport.events.push(egui::ViewportEvent::Close);
            let mut frame = eframe::Frame::_new_kittest();
            let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut gui, ctx, &mut frame));
            let cancelled = output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .into_iter()
                .flatten()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose));
            assert!(cancelled);
            // Without a running write only the list that was not uploaded is
            // left to ask about.
            let expected = if running {
                Confirm::Closing
            } else {
                Confirm::Close
            };
            assert_eq!(gui.confirm.take(), Some(expected));
            gui.jobs.finished(&JobKey::device(&gui.app.printers[0]));
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn saved_logos_and_confirmations_explain_their_limits() {
        let (mut gui, port, _) = logo_gui("logo_messages");
        let ctx = egui::Context::default();
        gui.logo_drafts.get_mut(&port).unwrap().dirty = false;
        let mut previous = None;
        for action in [LogoAction::Upload, LogoAction::Clear] {
            arm_logo(&mut gui, action);
            let text = logo_text(&mut gui, &ctx);
            let id = gui.logo_drafts[&port].previews[0].tiles[0].id();
            assert_eq!(*previous.get_or_insert(id), id);
            assert!(text.contains("This list was saved after an earlier upload. The printer may hold other logos if a later upload or clear did not finish, or if another program changed them."));
            assert!(text.contains(
                "Keep the printer switched on and Wrongta open until the operation finishes."
            ));
            assert_eq!(
                text.contains(
                    "Clearing also empties this list and deletes the copies saved on this PC."
                ),
                action == LogoAction::Clear
            );
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn unanswered_logo_commands_identify_the_printer_and_leave_its_contents_unknown() {
        let (mut gui, port, _) = logo_gui("unanswered_logos");
        let printer = gui.app.printers[0].clone();
        let name = gui.printer_name(&printer);
        let ctx = egui::Context::default();
        for (change, message) in [
            (
                LogoChange::Upload(gui.logo_drafts[&port].list.clone()),
                "The logo upload was not confirmed.",
            ),
            (LogoChange::Clear, "The clear command was not confirmed."),
        ] {
            gui.select_printer(1);
            gui.logo_drafts.get_mut(&port).unwrap().uncertain = false;
            gui.finish_logos(
                printer.clone(),
                LogoAttempt {
                    change,
                    failure: Some(StoredLogoError::Unconfirmed(
                        "The printer did not answer.".into(),
                    )),
                },
                None,
            );
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains(&name));
            assert!(error.ends_with(&format!("{message} The printer did not answer.")));
            gui.select_printer(0);
            assert!(gui.logo_drafts[&port].dirty && gui.logo_drafts[&port].uncertain);
            let text = logo_text(&mut gui, &ctx);
            assert!(text.contains("A previous logo operation did not finish or was not confirmed, so the printer's contents are unknown."));
            assert!(!text.contains("These changes have not been uploaded yet."));
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn reading_again_recovers_the_saved_list_and_protects_edits() {
        let (mut gui, port, path) = logo_gui("retry_logos");
        let dir = gui.app.settings_dir.clone();
        let blocked = dir.join("logos");
        let saved = gui.logo_drafts[&port].list.clone();
        let ctx = egui::Context::default();
        for dirty in [false, true] {
            gui.logo_drafts.clear();
            std::fs::write(&blocked, b"blocked").unwrap();
            gui.read_logos(port.clone(), Vec::new());
            gui.poll_jobs();
            std::fs::remove_file(&blocked).unwrap();
            stored_logos::save(&dir, &port, &saved).unwrap();
            if dirty {
                gui.read_logos(port.clone(), vec![path.clone(), path.clone()]);
                gui.poll_jobs();
            }
            let text = logo_text(&mut gui, &ctx);
            assert!(text.contains("Read again"));
            assert_eq!(text.contains("it would discard your changes"), dirty);
            gui.read_logos(port.clone(), Vec::new());
            gui.poll_jobs();
            let draft = &gui.logo_drafts[&port];
            assert_eq!(draft.load_error.is_some(), dirty);
            assert_eq!(draft.list.entries().len(), if dirty { 2 } else { 1 });
            if dirty {
                let draft = gui.logo_drafts.get_mut(&port).unwrap();
                draft.list.remove(1);
                assert!(!draft.can_retry_load());
                draft.list.remove(0);
                assert!(draft.can_retry_load());
                assert!(!logo_text(&mut gui, &ctx).contains("it would discard your changes"));
                gui.read_logos(port.clone(), Vec::new());
                gui.poll_jobs();
                let draft = &gui.logo_drafts[&port];
                assert!(draft.load_error.is_none());
                assert!(!draft.dirty);
                assert_eq!(draft.list, stored_logos::load(&dir, &port).unwrap());
            }
            std::fs::remove_dir_all(&blocked).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn logo_preview_and_device_writes_include_the_same_padding() {
        let (mut gui, port, path) = logo_gui("logo_bytes");
        image::GrayImage::new(2, 3).save(&path).unwrap();
        gui.read_logos(port.clone(), vec![path]);
        gui.poll_jobs();
        let list = gui.logo_drafts[&port].list.clone();
        let image = preview_image(&list.entries()[0]);
        assert_eq!(image.resolution(), [8, 8]);
        assert_eq!(image.pixels()[0], Color32::BLACK);
        assert!(image.pixels()[1..].iter().all(|p| *p == Color32::WHITE));
        let second = preview_image(&list.entries()[1]);
        for (i, pixel) in second.pixels().iter().enumerate() {
            let black = i / 8 < 3 && i % 8 < 2;
            assert_eq!(
                *pixel,
                if black {
                    Color32::BLACK
                } else {
                    Color32::WHITE
                }
            );
        }
        for (op, expected) in [
            (
                DeviceOp::UploadLogos(list),
                vec![
                    0x1b, 0x40, 0x1c, 0x71, 2, 1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0, 0, 1, 0, 1, 0,
                    0xe0, 0xe0, 0, 0, 0, 0, 0, 0,
                ],
            ),
            (
                DeviceOp::ClearLogos,
                vec![
                    0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                ],
            ),
        ] {
            sim(&gui).clear_writes();
            let outcome = run_device_op(
                gui.backend.clone(),
                gui.app.printers[0].clone(),
                gui.app.timeout,
                op,
            );
            outcome.result.unwrap();
            // The status queries around the command are not part of it.
            let port = &gui.app.printers[0].port_name;
            assert_eq!(sim(&gui).written(port), expected);
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_confirmation_expires_on_navigation_edits_and_operations() {
        let (mut gui, port, _) = logo_gui("logo_confirm");
        let ctx = egui::Context::default();
        for (tab, section, queue) in [
            (Tab::Dashboard, Section::Logo, false),
            (Tab::Settings, Section::Base, false),
            (Tab::Settings, Section::Logo, true),
        ] {
            gui.tab = Tab::Settings;
            gui.settings_section = Section::Logo;
            gui.settings_queue_tab = false;
            arm_logo(&mut gui, LogoAction::Upload);
            gui.tab = tab;
            gui.settings_section = section;
            gui.settings_queue_tab = queue;
            draw_once(&mut gui, &ctx, sized(900., 560.));
            assert!(gui.pending_logo.is_none());
        }
        gui.settings_queue_tab = false;
        arm_logo(&mut gui, LogoAction::Clear);
        gui.select_printer(1);
        assert!(gui.pending_logo.is_none());
        gui.select_printer(0);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        assert!(gui.pending_logo.is_none());
        gui.poll_jobs();
        arm_logo(&mut gui, LogoAction::Clear);
        gui.logo_drafts.get_mut(&port).unwrap().list.remove(0);
        gui.confirm_logos();
        assert!(gui.pending_logo.is_none());
        assert!(!gui.selected_busy());
        arm_logo(&mut gui, LogoAction::Upload);
        gui.confirm_logos();
        assert!(!gui.selected_busy());
        // The answer is for the printer it was asked for, however another
        // one came to be the selected one.
        arm_logo(&mut gui, LogoAction::Clear);
        gui.app.selected = Some(1);
        gui.confirm_logos();
        assert!(!gui.selected_busy());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_jobs_follow_the_original_printer_and_limit_each_drop() {
        let (mut gui, port, path) = logo_gui("logo_jobs");
        let other = gui.app.printers[1].port_name.clone();
        gui.read_logos(other.clone(), vec![path; DROP_LIMIT + 2]);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.poll_jobs();
        assert!(gui.pending_logo.is_none());
        assert_eq!(gui.logo_drafts[&other].list.entries().len(), DROP_LIMIT);
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 1);
        arm_logo(&mut gui, LogoAction::Upload);
        draw_once(&mut gui, &egui::Context::default(), sized(900., 560.));
        assert!(!gui.selected_busy());
        gui.confirm_logos();
        assert!(gui.selected_busy());
        gui.select_printer(1);
        gui.poll_jobs();
        let name = gui.printer_name(&gui.app.printers[0]);
        assert!(gui.toast.as_ref().unwrap().message.contains(&name));
        assert!(!gui.logo_drafts[&port].dirty);
        assert!(gui.logo_drafts[&other].dirty);
        assert_eq!(
            stored_logos::load(&gui.app.settings_dir, &port)
                .unwrap()
                .entries()[0]
                .rows,
            [0x80]
        );
        assert!(stored_logos::load(&gui.app.settings_dir, &other)
            .unwrap()
            .entries()
            .is_empty());
        gui.select_printer(0);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.confirm_logos();
        gui.select_printer(1);
        gui.poll_jobs();
        assert!(stored_logos::load(&gui.app.settings_dir, &port)
            .unwrap()
            .entries()
            .is_empty());
        assert!(gui.logo_drafts[&other].dirty);
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    /// The other printer with its serial number is unplugged while it stores
    /// the logos.
    #[test]
    fn a_logo_upload_ends_for_a_printer_that_got_another_name() {
        let (mut gui, first, _) = logo_gui("logo_renamed");
        let list = gui.logo_drafts[&first].list.clone();
        let printers = gui.app.printers.clone();
        let before = printers[2].port_name.clone();
        gui.select_printer(2);
        gui.logo_drafts.insert(
            before.clone(),
            LogoDraft {
                list,
                dirty: true,
                ..Default::default()
            },
        );
        arm_logo(&mut gui, LogoAction::Upload);
        gui.confirm_logos();
        gui.printers_read("Refresh", without_twin(&printers));
        let now = gui.app.selected_printer().unwrap().port_name.clone();
        assert_ne!(now, before);
        let waiting = "Wrongta is waiting for the printer";
        assert!(logo_text(&mut gui, &egui::Context::default()).contains(waiting));

        gui.poll_jobs();
        assert!(gui.app.last_error.is_none(), "{:?}", gui.app.last_error);
        assert!(!gui.logo_drafts.contains_key(&before));
        let text = logo_text(&mut gui, &egui::Context::default());
        assert!(!text.contains(waiting), "{text}");
        assert!(!text.contains("have not been uploaded yet"), "{text}");
        assert!(row_button(&mut gui, "Print logo 1"));
        // It is the printer on screen, so its name is left out.
        let message = &gui.toast.as_ref().unwrap().message;
        assert!(message.starts_with("The printer accepted"), "{message}");
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn a_drop_during_loading_uses_the_original_printer_and_paper_width() {
        let (mut gui, port, path) = logo_gui("queued_drop");
        image::GrayImage::new(576, 8).save(&path).unwrap();
        gui.app
            .settings
            .set("paper_width", SettingValue::Number(58))
            .unwrap();
        gui.read_logos(port.clone(), Vec::new());
        gui.read_logos(port.clone(), vec![path]);
        gui.select_printer(1);
        gui.poll_jobs();
        let entries = gui.logo_drafts[&port].list.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].width_bytes, 48);
        assert!(gui.queued_drops.is_empty());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn an_interrupted_worker_marks_only_the_original_upload_as_uncertain() {
        let (mut gui, port, _) = logo_gui("interrupted_upload");
        let key = JobKey::device(gui.app.selected_printer().unwrap());
        let draft = gui.logo_drafts.get_mut(&port).unwrap();
        draft.dirty = false;
        draft.writing = Some((key.clone(), LogoAction::Upload));
        gui.select_printer(1);
        gui.job_failed(&key, "The worker stopped unexpectedly.".into());
        let draft = &gui.logo_drafts[&port];
        assert!(draft.writing.is_none() && draft.uncertain && draft.dirty);
        assert_eq!(gui.logo_drafts.len(), 1);
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn failed_logo_opens_preserve_prior_uncertainty_and_report_the_cause() {
        let (mut gui, port, _) = logo_gui("logo_open_failure");
        let list = gui.logo_drafts[&port].list.clone();
        let ctx = egui::Context::default();
        for action in [LogoAction::Clear, LogoAction::Upload] {
            for (uncertain, dirty) in [(false, false), (false, true), (true, false), (true, true)] {
                let draft = gui.logo_drafts.get_mut(&port).unwrap();
                draft.uncertain = uncertain;
                draft.dirty = dirty;
                arm_logo(&mut gui, action);
                sim(&gui).fail_next_open();
                gui.confirm_logos();
                gui.poll_jobs();
                let draft = &gui.logo_drafts[&port];
                assert!(draft.writing.is_none());
                assert_eq!(draft.uncertain, uncertain);
                assert_eq!(draft.dirty, dirty);
                assert_eq!(draft.list, list);
                let error = gui.app.last_error.as_ref().unwrap();
                let operation = match action {
                    LogoAction::Upload => "upload",
                    LogoAction::Clear => "clear operation",
                };
                assert_eq!(
                    error,
                    &format!(
                        "The logo {operation} failed, and the printer's stored logos are unchanged by this attempt. \
                         The simulated printer could not be opened."
                    )
                );
                assert_eq!(
                    logo_text(&mut gui, &ctx).contains("These changes have not been uploaded yet."),
                    dirty && !uncertain
                );
            }
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn failed_logo_writes_leave_the_printer_contents_unknown() {
        let (mut gui, port, _) = logo_gui("logo_failure");
        for action in [LogoAction::Clear, LogoAction::Upload] {
            let draft = gui.logo_drafts.get_mut(&port).unwrap();
            draft.dirty = false;
            draft.uncertain = false;
            arm_logo(&mut gui, action);
            // The status query of three bytes still gets through.
            sim(&gui).fail_after(Some(3));
            gui.confirm_logos();
            gui.poll_jobs();
            sim(&gui).fail_after(None);
            let draft = &gui.logo_drafts[&port];
            assert!(draft.uncertain);
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains("contents are unknown"));
            assert!(error.contains("simulated write failed"));
            assert_eq!(draft.dirty, action == LogoAction::Upload);
            assert_eq!(draft.list.entries().len(), 1);
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_storage_errors_keep_files_and_distinguish_printer_success() {
        let (mut gui, port, path) = logo_gui("logo_storage");
        let blocked = gui.app.settings_dir.join("logos");
        std::fs::write(&blocked, b"preserve").unwrap();
        gui.logo_drafts.clear();
        gui.read_logos(port.clone(), Vec::new());
        gui.poll_jobs();
        assert!(gui.logo_drafts[&port]
            .load_error
            .as_ref()
            .unwrap()
            .contains("load"));
        gui.read_logos(port.clone(), vec![path]);
        gui.poll_jobs();
        assert!(gui.logo_drafts[&port].dirty);
        for (action, reason) in [
            (LogoAction::Upload, "save the uploaded"),
            (LogoAction::Clear, "remove the saved"),
        ] {
            arm_logo(&mut gui, action);
            gui.confirm_logos();
            gui.poll_jobs();
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains("printer accepted the data") && error.contains(reason));
            assert_eq!(std::fs::read(&blocked).unwrap(), b"preserve");
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_drop_is_scoped_to_the_tab_and_checks_the_total_size() {
        let (mut gui, port, path) = logo_gui("logo_drop");
        image::GrayImage::new(384, 1024).save(&path).unwrap();
        let input = || {
            let mut input = sized(900., 560.);
            input.dropped_files = dropped(&[&path, &path]).dropped_files;
            input
        };
        let ctx = egui::Context::default();
        gui.tab = Tab::Dashboard;
        draw_once(&mut gui, &ctx, input());
        gui.poll_jobs();
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 1);
        gui.tab = Tab::Settings;
        arm_logo(&mut gui, LogoAction::Upload);
        draw_once(&mut gui, &ctx, input());
        gui.poll_jobs();
        assert!(gui.pending_logo.is_none());
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 2);
        assert!(gui.app.last_error.as_ref().unwrap().contains("65536"));
        assert!(!gui.selected_busy());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }
}
