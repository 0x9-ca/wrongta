//! Messages and questions: the toast, the error banner and the dialogs that
//! need an answer.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::RichText;

use rongta_app::LogEntry;
use rongta_image::stored_logos::LogoList;

use super::profile::Import;
use super::style::{ERROR, SUCCESS};
use super::RongtaGui;

/// How long a toast stays.
const TOAST_TIME: Duration = Duration::from_secs(6);

pub(super) struct Toast {
    pub(super) message: String,
    pub(super) ok: bool,
    /// When it was first drawn. A minimised window draws nothing, and the
    /// message must not run out before anybody can see it.
    shown: Option<Instant>,
}

/// A question the user must answer before the GUI continues.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Confirm {
    /// Switch to the printer with this port name (shown by the name, its
    /// Windows queues) although there are unsaved changes.
    SwitchPrinter(String, String),
    /// Load the saved settings again although there are unsaved changes.
    LoadSettings,
    /// Write the settings over a file that exists.
    ReplaceExport(PathBuf),
    /// Use the values of a settings file.
    Import(Box<Import>),
    /// Delete every Rongta print queue.
    RemoveQueues,
    /// Close the window although something would be lost.
    Close,
    /// Close the window as soon as the work that must not be cut off is done.
    Closing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Cancel,
    /// Do what was asked for.
    Go,
    /// Save first, then do it.
    SaveFirst,
    /// Keep the changes and use them for the other printer.
    Keep,
}

/// What a dialog shows. The first button is the main one, and Cancel is
/// added behind the others.
struct Question {
    title: &'static str,
    text: Vec<String>,
    /// Shown as a list below the text.
    details: Vec<String>,
    buttons: Vec<(&'static str, Answer, bool)>,
}

impl Question {
    fn new(title: &'static str) -> Self {
        Question {
            title,
            text: Vec::new(),
            details: Vec::new(),
            buttons: Vec::new(),
        }
    }

    fn text(mut self, text: impl Into<String>) -> Self {
        self.text.push(text.into());
        self
    }

    fn button(self, label: &'static str, answer: Answer) -> Self {
        self.button_if(true, label, answer)
    }

    fn button_if(mut self, enabled: bool, label: &'static str, answer: Answer) -> Self {
        self.buttons.push((label, answer, enabled));
        self
    }
}

impl RongtaGui {
    /// Draw a question over the window.
    pub(super) fn ask(&self, ctx: &egui::Context, confirm: &Confirm) -> Option<Answer> {
        let question = self.question(confirm);
        let answer = crate::pages::question(
            ctx,
            "window",
            question.title,
            &question.buttons,
            "Cancel",
            |ui| {
                for text in &question.text {
                    ui.label(text);
                }
                for line in &question.details {
                    ui.label(RichText::new(line).small());
                }
            },
        )?;
        Some(answer.unwrap_or(Answer::Cancel))
    }

    pub(super) fn toast(&mut self, message: impl Into<String>, ok: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            ok,
            shown: None,
        });
    }

    /// Say so when files were dropped where nothing opens them.
    fn refuse_drop(&mut self, ctx: &egui::Context, reason: &str) {
        if !crate::pages::files::dropped_files(ctx).is_empty() {
            self.toast(reason, false);
        }
    }

    /// Before the pages are drawn: nothing below a question may change.
    pub(super) fn refuse_drop_on_question(&mut self, ctx: &egui::Context) {
        if self.confirm.is_some() {
            self.refuse_drop(
                ctx,
                "The dropped file was not opened. Answer the question first.",
            );
        }
    }

    /// After the page that is shown has taken what it can use.
    pub(super) fn refuse_unused_drop(&mut self, ctx: &egui::Context) {
        self.refuse_drop(
            ctx,
            "Nothing on this page opens a file. Drop it on the page that is to use it.",
        );
    }

    /// Show an error in the error banner (it stays until dismissed) and keep
    /// it in the Activity log. No toast repeats it.
    pub(super) fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        if self.confirm == Some(Confirm::Closing) {
            // The window must not close before somebody has read this.
            self.confirm = None;
        }
        self.app.log.push(LogEntry::error(message.clone()));
        self.app.last_error = Some(message);
        self.error_is_new = true;
        // "Query status: done" from a moment ago would contradict it.
        self.toast = self.toast.take().filter(|toast| !toast.ok);
    }

    pub(super) fn report_success(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::success(message.clone()));
        self.toast(message, true);
    }

    /// Show a message above every page until the user hides it.
    pub(super) fn add_notice(&mut self, message: String) {
        self.app.log.push(LogEntry::info(message.clone()));
        self.notices.push(message);
    }

    /// What closing the window would lose, one line each.
    pub(super) fn unsaved_work(&self) -> Vec<String> {
        let mut work = Vec::new();
        let owner = match (self.app.selected_printer(), &self.missing) {
            (Some(printer), _) => Some(self.printer_name(printer)),
            (None, Some(owner)) => Some(owner.name.clone()),
            (None, None) => None,
        };
        if self.has_unsaved_settings() {
            work.push(match &owner {
                Some(name) => format!("The settings of {name}."),
                None => "The settings, which belong to no printer yet.".to_string(),
            });
        }
        if !self.queue_panel.edits.is_empty() {
            work.push(format!(
                "The Windows queue settings of {}.",
                self.edited_queue()
            ));
        }
        for (port, draft) in &self.logo_drafts {
            if draft.dirty && draft.list != LogoList::default() {
                let printer = self.app.printers.iter().find(|p| p.port_name == *port);
                let name = printer.map_or_else(|| port.clone(), |p| self.printer_name(p));
                work.push(format!("The list of logos for {name}, not uploaded yet."));
            }
        }
        work.extend(self.pages.iter().flat_map(|entry| entry.page.unfinished()));
        work.sort();
        work
    }

    /// The queue that the unsaved Windows queue settings belong to.
    fn edited_queue(&self) -> String {
        match &self.queue_panel.view {
            Some(Ok(view)) => view.queue.clone(),
            _ => "the queue".to_string(),
        }
    }

    fn question(&self, confirm: &Confirm) -> Question {
        match confirm {
            Confirm::SwitchPrinter(_, name) => self.switch_question(name),
            Confirm::LoadSettings => Question::new("Unsaved changes")
                .text("Loading the saved settings discards the changes you have not saved.")
                .button("Discard changes and load", Answer::Go),
            Confirm::ReplaceExport(path) => Question::new("Replace the file?")
                .text(format!(
                    "{} exists already. Exporting replaces its content with the settings shown \
                     now. To use the settings in that file instead, press Cancel and then Import.",
                    path.display()
                ))
                .button("Replace", Answer::Go),
            Confirm::Import(import) => import_question(import),
            Confirm::RemoveQueues => {
                let mut question = Question::new("Remove the Rongta queues?").text(
                    "Delete every Windows print queue of this PC that uses a Rongta driver? A \
                     queue with waiting print jobs goes away only after they were printed or \
                     deleted.",
                );
                if self.elevated == Some(false) {
                    question = question.text(
                        "This usually needs administrator rights, and Wrongta was started \
                         without them.",
                    );
                }
                question.button("Remove", Answer::Go)
            }
            Confirm::Close => {
                let mut question = Question::new("Close Wrongta?").text(
                    "This is not finished or not saved, and it is lost when the window closes:",
                );
                question.details = self.unsaved_work();
                // Queue settings and logos are saved by jobs with questions of
                // their own, so only plain settings can be saved on the way out.
                let settings_only = self.has_unsaved_settings() && question.details.len() == 1;
                if settings_only && self.app.selected_printer().is_some() {
                    question = question.button_if(
                        self.text_edits.is_empty(),
                        "Save and close",
                        Answer::SaveFirst,
                    );
                }
                question.button("Discard and close", Answer::Go)
            }
            Confirm::Closing => Question::new("Close Wrongta?").text(format!(
                "{} is still running. The window closes when it has finished.",
                self.jobs.blocks_closing().unwrap_or("An operation")
            )),
        }
    }

    fn switch_question(&self, name: &str) -> Question {
        let question = Question::new("Unsaved changes");
        // Windows queue settings are saved only by their own Save button (a
        // job that may ask for administrator rights), so there is no "Save,
        // then switch" for them.
        let queue_edits = !self.queue_panel.edits.is_empty();
        let settings_edits = self.has_unsaved_settings();
        if self.app.selected_printer().is_none() {
            let Some(owner) = &self.missing else {
                return question
                    .text(format!(
                        "The settings were changed while no printer was selected. Use them for \
                         {name}, or discard them and load the settings saved for {name}. They \
                         are not saved until you press Save."
                    ))
                    .button("Keep the changes for this printer", Answer::Keep)
                    .button("Discard changes", Answer::Go);
            };
            let what = match (settings_edits, queue_edits) {
                (true, true) => "settings and Windows queue settings",
                (false, true) => "Windows queue settings",
                _ => "settings",
            };
            return question
                .text(format!(
                    "The unsaved {what} belong to {owner}, which is not connected. Switching to \
                     {name} discards them. To keep them, press Cancel, connect {owner} and press \
                     Refresh.",
                    owner = owner.name
                ))
                .button("Discard changes", Answer::Go);
        }
        let mut question = question;
        if settings_edits {
            question = question.text(format!(
                "The settings have unsaved changes. Switching to {name} loads its settings and \
                 discards the changes unless you save them first."
            ));
        }
        if queue_edits {
            question = question.text(format!(
                "The Windows queue settings of {} have unsaved changes. Switching to {name} shows \
                 its own queue and discards them. To keep them, press Cancel and save them with \
                 the Save button at the bottom of the Windows queue settings tab.",
                self.edited_queue()
            ));
        } else {
            question = question.button_if(
                self.text_edits.is_empty(),
                "Save, then switch",
                Answer::SaveFirst,
            );
        }
        question.button("Discard changes", Answer::Go)
    }

    pub(super) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        // A running job can finish while the question is open. Nothing is
        // left to ask about then.
        let settled = match confirm {
            Confirm::SwitchPrinter(..) => !self.has_unsaved_edits(),
            Confirm::Closing => self.jobs.blocks_closing().is_none(),
            _ => false,
        };
        let answer = if settled {
            Some(Answer::Go)
        } else {
            self.ask(ctx, &confirm)
        };
        let Some(answer) = answer else { return };
        self.confirm = None;
        if answer == Answer::Cancel {
            return;
        }
        match confirm {
            Confirm::SwitchPrinter(port, name) => {
                // Saving never drops unsaved queue edits.
                if answer == Answer::SaveFirst
                    && (!self.queue_panel.edits.is_empty() || !self.save_settings())
                {
                    return;
                }
                match self.app.printers.iter().position(|p| p.port_name == port) {
                    Some(index) if answer == Answer::Keep => self.select_with_changes(index),
                    Some(index) => self.select_printer(index),
                    None => self.toast(format!("{name} is no longer connected"), false),
                }
            }
            Confirm::LoadSettings => self.reload_settings(),
            Confirm::ReplaceExport(path) => self.write_export(&path, true),
            Confirm::Import(import) => self.apply_import(*import),
            Confirm::RemoveQueues => self.remove_queues(),
            Confirm::Close => {
                if answer == Answer::SaveFirst && !self.save_settings() {
                    return;
                }
                self.close_confirmed = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            // What is still unsaved is asked about then.
            Confirm::Closing => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
        }
    }

    pub(super) fn toast_area(&mut self, ctx: &egui::Context) {
        let Some(toast) = &mut self.toast else { return };
        if toast.shown.get_or_insert_with(Instant::now).elapsed() > TOAST_TIME {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let color = if toast.ok { SUCCESS } else { ERROR };
        let width = (ctx.content_rect().width() - 60.0).clamp(120.0, 520.0);
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            // What lies below it can still be clicked and scrolled.
            .interactable(false)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(width);
                    ui.colored_label(color, &toast.message);
                });
            });
    }
}

fn import_question(import: &Import) -> Question {
    let mut question = Question::new("Import these settings?").text(format!(
        "{} changes the settings below. Settings that the file does not name keep their value. \
         Nothing is saved or sent to the printer until you do that yourself.",
        import.path.display()
    ));
    question.details = import
        .changes
        .iter()
        .map(|c| format!("{}: {} instead of {}", c.label, c.after, c.before))
        .collect();
    if !import.problems.is_empty() {
        question.details.push(format!(
            "Not used, because these lines are not valid ({}):",
            import.problems.len()
        ));
        question.details.extend(import.problems.iter().cloned());
    }
    question.button("Import", Answer::Go)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{demo_gui, draw_once, logo_gui, queue_gui, sized};
    use super::super::Tab;
    use super::*;
    use rongta_settings::SettingValue;

    /// Draw a frame, press `button` of the dialog and draw the next one.
    /// Returns the viewport commands.
    fn press(gui: &mut RongtaGui, button: &str) -> Vec<egui::ViewportCommand> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(sized(900.0, 560.0), |ui| gui.draw(ui));
        output = {
            output.textures_delta.clear();
            ctx.run_ui(sized(900.0, 560.0), |ui| gui.draw(ui))
        };
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        let bounds = update
            .nodes
            .iter()
            .rev()
            .find(|(_, node)| node.label() == Some(button))
            .unwrap_or_else(|| panic!("no button {button}"))
            .1
            .bounds()
            .unwrap();
        let pos = egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        );
        let mut commands = Vec::new();
        for pressed in [true, false] {
            let mut input = sized(900.0, 560.0);
            input.events.push(egui::Event::PointerMoved(pos));
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            let mut output = ctx.run_ui(input, |ui| gui.draw(ui));
            output.textures_delta.clear();
            for viewport in output.viewport_output.values_mut() {
                commands.append(&mut viewport.commands);
            }
        }
        commands
    }

    fn closes(commands: &[egui::ViewportCommand]) -> bool {
        commands
            .iter()
            .any(|c| matches!(c, egui::ViewportCommand::Close))
    }

    fn change_density(gui: &mut RongtaGui) {
        gui.edit_setting("density", SettingValue::Number(5))
            .unwrap();
        assert!(gui.app.has_unsaved_changes());
    }

    #[test]
    fn closing_lists_everything_that_would_be_lost() {
        let (mut gui, _) = queue_gui("close_list", &[("BackCounter", "USB001")]);
        assert!(gui.unsaved_work().is_empty());
        change_density(&mut gui);
        assert_eq!(gui.unsaved_work(), ["The settings of BackCounter."]);
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        assert_eq!(gui.unsaved_work().len(), 2);
        assert!(gui.unsaved_work()[0].contains("Windows queue settings of BackCounter"));
        // Queue changes need their own Save button, so closing cannot offer
        // to save everything.
        let question = gui.question(&Confirm::Close);
        assert_eq!(question.details.len(), 2);
        assert!(question.buttons.iter().all(|b| b.1 != Answer::SaveFirst));

        let (gui, port, _) = logo_gui("close_logo_list");
        let printer = gui
            .app
            .printers
            .iter()
            .find(|p| p.port_name == port)
            .unwrap();
        let work = gui.unsaved_work();
        assert_eq!(work.len(), 1);
        assert!(work[0].contains(&gui.printer_name(printer)), "{work:?}");
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn the_close_question_saves_discards_or_keeps_the_window() {
        let mut gui = demo_gui("close_answers");
        change_density(&mut gui);
        gui.confirm = Some(Confirm::Close);
        assert!(!closes(&press(&mut gui, "Cancel")));
        assert!(!gui.close_confirmed && gui.app.has_unsaved_changes());

        gui.confirm = Some(Confirm::Close);
        assert!(closes(&press(&mut gui, "Discard and close")));
        assert!(gui.close_confirmed && gui.app.has_unsaved_changes());

        gui.close_confirmed = false;
        gui.confirm = Some(Confirm::Close);
        assert!(closes(&press(&mut gui, "Save and close")));
        assert!(gui.close_confirmed && !gui.app.has_unsaved_changes());
        assert!(gui
            .app
            .settings_path(&gui.app.printers[0].port_name)
            .is_file());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn changes_of_a_missing_printer_are_not_offered_to_another() {
        let mut gui = demo_gui("switch_missing");
        let printers = gui.app.printers.clone();
        let owner = gui.printer_name(&printers[0]);
        change_density(&mut gui);
        gui.printers_read("Refresh", printers[1..].to_vec());
        assert_eq!(gui.unsaved_work(), [format!("The settings of {owner}.")]);
        gui.request_select(0);
        let confirm = gui.confirm.clone().unwrap();
        let question = gui.question(&confirm);
        assert!(question.text[0].contains(&owner), "{:?}", question.text);
        assert_eq!(question.buttons.len(), 1);
        press(&mut gui, "Discard changes");
        assert_eq!(gui.app.selected, Some(0));
        assert!(!gui.has_unsaved_edits());
        assert_eq!(gui.missing, None);
    }

    #[test]
    fn changes_made_without_a_printer_can_move_to_the_first_one() {
        let mut gui = demo_gui("switch_nobody");
        let printers = std::mem::take(&mut gui.app.printers);
        gui.app.selected = None;
        gui.loaded_port = None;
        change_density(&mut gui);
        gui.printers_read("Refresh", printers.clone());
        assert_eq!(gui.app.selected, None, "the changes belong to nobody");
        gui.request_select(1);
        press(&mut gui, "Keep the changes for this printer");
        assert_eq!(gui.app.selected, Some(1));
        assert_eq!(gui.app.settings.get_u32("density"), 5);
        assert!(gui.app.has_unsaved_changes());
    }

    #[test]
    fn loading_the_saved_settings_asks_before_it_discards_changes() {
        let mut gui = demo_gui("load_asks");
        gui.request_reload();
        assert_eq!(gui.confirm, None);
        change_density(&mut gui);
        gui.request_reload();
        assert_eq!(gui.confirm, Some(Confirm::LoadSettings));
        assert_eq!(gui.app.settings.get_u32("density"), 5);
        press(&mut gui, "Discard changes and load");
        assert_eq!(gui.app.settings.get_u32("density"), 8);
        assert!(!gui.app.has_unsaved_changes());
    }

    #[test]
    fn a_switch_question_answers_itself_when_nothing_is_left_to_lose() {
        let mut gui = demo_gui("switch_settled");
        change_density(&mut gui);
        gui.request_select(1);
        assert!(gui.confirm.is_some());
        gui.app.dirty = false;
        draw_once(&mut gui, &egui::Context::default(), sized(900.0, 560.0));
        assert_eq!(gui.confirm, None);
        assert_eq!(gui.app.selected, Some(1));
    }

    #[test]
    fn a_long_error_leaves_its_buttons_on_screen() {
        let mut gui = demo_gui("long_error");
        gui.tab = Tab::Dashboard;
        gui.report_error("The tool failed. ".repeat(400));
        press(&mut gui, "Dismiss");
        assert_eq!(gui.app.last_error, None);
    }

    #[test]
    fn an_error_hides_the_success_before_it() {
        let mut gui = demo_gui("toast_error");
        gui.toast("Query status: done", true);
        gui.report_error("Query status failed");
        assert!(gui.toast.is_none());
        // What went wrong is still said.
        gui.toast("The file was not opened", false);
        gui.report_error("Query status failed");
        assert!(gui.toast.is_some());
    }

    /// The time of a message starts when it is first drawn: a minimised
    /// window draws nothing.
    #[test]
    fn a_message_waits_until_it_can_be_seen() {
        let mut gui = demo_gui("toast_time");
        gui.toast("done", true);
        assert!(gui.toast.as_ref().unwrap().shown.is_none());
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(900.0, 560.0));
        assert!(gui.toast.as_ref().unwrap().shown.is_some());
        gui.toast.as_mut().unwrap().shown = Instant::now().checked_sub(TOAST_TIME * 2);
        draw_once(&mut gui, &ctx, sized(900.0, 560.0));
        assert!(gui.toast.is_none());
    }
}
