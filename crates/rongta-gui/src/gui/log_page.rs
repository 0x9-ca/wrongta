//! The Activity tab.

use std::fmt::Write as _;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use eframe::egui;
use egui::RichText;

use rongta_app::user_files::{self, WriteMode};
use rongta_app::{LogEntry, LogKind};

use super::style::{ACCENT, ERROR, SUCCESS, WEAK_TEXT};
use super::RongtaGui;

/// The word for the kind of an entry, on screen and in a copy.
fn kind_text(kind: LogKind) -> &'static str {
    match kind {
        LogKind::Error => "error",
        LogKind::Success => "ok",
        LogKind::Sent => "sent",
        LogKind::Received => "received",
        LogKind::Info => "info",
    }
}

/// The log as text, one entry on a line, for a mail to whoever helps.
fn log_text(log: &[LogEntry]) -> String {
    let mut text = format!("Wrongta {} activity\n", env!("CARGO_PKG_VERSION"));
    for entry in log {
        // Continuation lines are indented, so that every entry can be told
        // from the text of the one before.
        let message = entry.message.replace('\n', "\n    ");
        // Writing to a String cannot fail.
        let _ = writeln!(
            text,
            "{}  {:<8}  {message}",
            entry.time_text(),
            kind_text(entry.kind)
        );
    }
    text
}

/// Save `text` in `folder` as `<stem>.txt`, or as the first
/// `<stem>-<number>.txt` that does not exist yet.
fn save_new(folder: &Path, stem: &str, text: &str) -> Result<PathBuf, String> {
    let names = (2..1000).map(|number| format!("{stem}-{number}.txt"));
    for name in std::iter::once(format!("{stem}.txt")).chain(names) {
        let path = folder.join(name);
        match user_files::write(folder, &path, text, WriteMode::New) {
            Ok(()) => return Ok(path),
            Err(e) if e.source.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(format!("{} holds too many of them", folder.display()))
}

impl RongtaGui {
    /// `scroll`: the entries scroll below the buttons.
    pub(super) fn log_page(&mut self, ui: &mut egui::Ui, scroll: bool) {
        self.log_buttons(ui);
        if !scroll {
            self.log_entries(ui);
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt("log")
            .auto_shrink([false, true])
            .stick_to_bottom(true)
            .show(ui, |ui| self.log_entries(ui));
    }

    fn log_buttons(&mut self, ui: &mut egui::Ui) {
        ui.heading("Activity");
        let any = !self.app.log.is_empty();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(any, egui::Button::new("Copy all"))
                .on_hover_text("Copies every entry as text")
                .clicked()
            {
                ui.ctx().copy_text(log_text(&self.app.log));
                self.toast("Copied the activity log", true);
            }
            if ui
                .add_enabled(any, egui::Button::new("Save to file"))
                .on_hover_text("Saves every entry as a new text file in your Documents folder")
                .clicked()
            {
                self.save_log();
            }
            if ui.add_enabled(any, egui::Button::new("Clear")).clicked() {
                self.app.log.clear();
            }
        });
        ui.separator();
    }

    /// Save the log under a name that no file has yet.
    fn save_log(&mut self) {
        let Some(folder) = self.files_dir.clone() else {
            self.report_error(
                "The activity log was not saved: Windows names no Documents folder. Use \"Copy \
                 all\" instead.",
            );
            return;
        };
        match save_new(&folder, "wrongta-activity", &log_text(&self.app.log)) {
            Ok(path) => {
                self.report_success(format!("Saved the activity log as {}.", path.display()))
            }
            Err(e) => self.report_error(format!("The activity log was not saved: {e}")),
        }
    }

    fn log_entries(&self, ui: &mut egui::Ui) {
        // Each entry has its time and a short coloured tag followed by the
        // message in the normal text colour.
        for entry in &self.app.log {
            let color = match entry.kind {
                LogKind::Error => ERROR,
                LogKind::Success => SUCCESS,
                LogKind::Sent | LogKind::Received => ACCENT,
                LogKind::Info => WEAK_TEXT,
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(entry.time_text())
                        .monospace()
                        .color(WEAK_TEXT),
                );
                ui.label(
                    RichText::new(kind_text(entry.kind))
                        .monospace()
                        .color(color),
                );
                ui.label(entry.message.as_str());
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::demo_gui;
    use super::*;

    #[test]
    fn a_copy_of_the_log_has_the_time_and_the_kind_of_every_entry() {
        let mut entry = LogEntry::error("first line\nsecond line");
        entry.time = std::time::SystemTime::UNIX_EPOCH;
        let text = log_text(&[entry]);
        let mut lines = text.lines();
        assert_eq!(
            lines.next().unwrap(),
            format!("Wrongta {} activity", env!("CARGO_PKG_VERSION"))
        );
        let line = lines.next().unwrap();
        assert!(line.contains(":00:00"), "{line}");
        assert!(line.contains("  error     first line"), "{line}");
        assert_eq!(lines.next(), Some("    second line"));
    }

    #[test]
    fn the_log_is_saved_as_a_new_file_and_the_message_names_it() {
        let mut gui = demo_gui("log_save");
        let dir = gui.app.settings_dir.clone();
        std::fs::create_dir_all(&dir).unwrap();
        gui.files_dir = Some(dir.clone());
        gui.app.log.push(LogEntry::info("something happened"));
        gui.save_log();
        let files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let [file] = files.as_slice() else {
            panic!("{files:?}");
        };
        assert!(std::fs::read_to_string(file)
            .unwrap()
            .contains("something happened"));
        let message = &gui.toast.as_ref().unwrap().message;
        assert!(message.contains(&file.display().to_string()), "{message}");
        // The next one gets a name of its own.
        gui.save_log();
        assert!(dir.join("wrongta-activity-2.txt").is_file());
        gui.files_dir = None;
        gui.save_log();
        assert!(gui.app.last_error.is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
