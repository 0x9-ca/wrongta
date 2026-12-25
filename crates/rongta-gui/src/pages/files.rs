//! Files that the user names: paths that are typed or pasted, files dropped
//! on the window, and texts saved under a name that is not taken yet.

use std::io;
use std::path::{Path, PathBuf};

use eframe::egui;
use rongta_app::user_files::{self, WriteMode};

use super::{labelled, PageAction, PageEnv, Worker};

/// A path as the user typed or pasted it, without the quotes that Explorer's
/// "Copy as path" puts around it. Empty when nothing was entered.
pub(crate) fn typed_path(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .unwrap_or(text)
        .trim()
}

/// The file that the user typed or pasted. A name without a folder belongs to
/// `folder`, which is Documents. Without one it is refused, because it would
/// mean the folder the program was started in.
pub(crate) fn full_path(text: &str, folder: Option<&Path>) -> Result<PathBuf, String> {
    let text = typed_path(text);
    if text.is_empty() {
        return Err("Type or paste the path of a file first.".into());
    }
    let path = match folder {
        Some(folder) => folder.join(text),
        None => PathBuf::from(text),
    };
    if !path.is_absolute() {
        return Err(format!(
            "{text} does not say which folder it is in. Type or paste the whole path of the file."
        ));
    }
    Ok(path)
}

/// The field for the path of a file with the button that opens it. True when
/// the user pressed the button, or Enter in the field. `busy` shows that a
/// file is being read.
pub(crate) fn file_field(
    ui: &mut egui::Ui,
    name: &str,
    path: &mut String,
    button: &str,
    busy: bool,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        let field = labelled(ui, name, |ui| {
            let width = ui.available_width().min(360.0);
            ui.add(egui::TextEdit::singleline(path).desired_width(width))
        });
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let typed = !typed_path(path).is_empty();
        let open = ui
            .add_enabled(typed, egui::Button::new(button))
            .on_disabled_hover_text("Type or paste the path of a file first.");
        if busy {
            ui.spinner();
        }
        typed && (open.clicked() || enter)
    })
    .inner
}

/// Take the files dropped on the window. Only the page that is shown may
/// call this.
pub(crate) fn dropped_files(ctx: &egui::Context) -> Vec<PathBuf> {
    let files = ctx.input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
    files.iter().map(|file| file.path().to_path_buf()).collect()
}

/// The file dropped on the window, for a page that opens one at a time.
pub(crate) fn dropped_file(ctx: &egui::Context, actions: &mut Vec<PageAction>) -> Option<PathBuf> {
    let files = dropped_files(ctx);
    if files.len() > 1 {
        actions.push(PageAction::Toast {
            message: "Only the first of the dropped files is used.".into(),
            ok: false,
        });
    }
    files.into_iter().next()
}

/// Whether this program must leave the user's own files alone. The designs
/// and the logo copies are in a folder that every program of the user can
/// change. While this program has administrator rights and the others do not,
/// one of them could redirect the folder and have other files read or changed.
#[cfg(windows)]
pub(crate) fn user_files_blocked() -> bool {
    rongta_app::elevate::shares_profile_with_unelevated().unwrap_or(true)
}

#[cfg(not(windows))]
pub(crate) fn user_files_blocked() -> bool {
    false
}

/// `<stem>.txt` in `folder`, or the first `<stem>-<number>.txt` that is not
/// taken.
pub(crate) fn free_name(folder: &Path, stem: &str) -> PathBuf {
    let names = (2..1000).map(|number| format!("{stem}-{number}.txt"));
    std::iter::once(format!("{stem}.txt"))
        .chain(names)
        .map(|name| folder.join(name))
        .find(|path| !path.exists())
        .unwrap_or_else(|| folder.join(format!("{stem}.txt")))
}

/// Save `text` as `path`, which must not exist yet.
pub(crate) fn save_new(path: PathBuf, text: &str) -> Result<PathBuf, String> {
    // The write would create a missing folder, also one that is only a
    // typing error.
    let folder = path.parent().filter(|folder| folder.is_dir());
    let folder = folder.ok_or_else(|| {
        format!(
            "{} was not saved, because this folder does not exist.",
            path.display()
        )
    })?;
    match user_files::write(folder, &path, text, WriteMode::New) {
        Ok(()) => Ok(path),
        Err(e) if e.source.kind() == io::ErrorKind::AlreadyExists => Err(format!(
            "{} exists already and was not changed. Choose another name.",
            path.display()
        )),
        Err(e) => Err(e.into()),
    }
}

/// The path field and the button that save a text to a new file.
pub(crate) struct NewFile {
    /// Start of the name that is suggested.
    stem: &'static str,
    path: String,
    /// A name was asked for.
    suggested: bool,
    suggestion: Worker<PathBuf>,
    saving: Worker<PathBuf>,
    saved: Option<PathBuf>,
}

impl NewFile {
    pub(crate) fn new(stem: &'static str) -> Self {
        NewFile {
            stem,
            path: String::new(),
            suggested: false,
            suggestion: Worker::default(),
            saving: Worker::default(),
            saved: None,
        }
    }

    /// Fill in the field as a user would.
    #[cfg(test)]
    pub(crate) fn set_path(&mut self, path: &str) {
        self.path = path.to_owned();
    }

    /// `enabled` says whether there is a text to save.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        env: &PageEnv,
        button: &str,
        enabled: bool,
        text: impl FnOnce() -> String,
        actions: &mut Vec<PageAction>,
    ) {
        if let (false, Some(folder)) = (self.suggested, env.files_dir) {
            self.suggested = true;
            // Looking for a free name can take a while in a folder on a
            // network drive.
            let (folder, stem) = (folder.to_path_buf(), self.stem);
            self.suggestion.start(ui.ctx(), env.synchronous, move || {
                Ok(free_name(&folder, stem))
            });
        }
        if let Some(Ok(path)) = self.suggestion.poll() {
            if self.path.is_empty() {
                self.path = path.display().to_string();
            }
        }
        let label = ui.label("File");
        ui.add(egui::TextEdit::singleline(&mut self.path).desired_width(600.0))
            .labelled_by(label.id);
        ui.horizontal_wrapped(|ui| {
            let ready = enabled && !self.saving.is_running();
            if ui.add_enabled(ready, egui::Button::new(button)).clicked() {
                self.saved = None;
                match full_path(&self.path, env.files_dir) {
                    Ok(path) => {
                        let text = text();
                        self.saving
                            .start(ui.ctx(), env.synchronous, move || save_new(path, &text));
                    }
                    Err(e) => actions.push(PageAction::Error(e)),
                }
            }
            if self.saving.is_running() {
                ui.spinner();
            }
        });
        match self.saving.poll() {
            Some(Ok(path)) => self.saved = Some(path),
            Some(Err(e)) => actions.push(PageAction::Error(e)),
            None => {}
        }
        if let Some(path) = &self.saved {
            let path = path.display().to_string();
            ui.label(format!("Saved as {path}"));
            if ui.button("Copy the path").clicked() {
                ui.ctx().copy_text(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::TestDir;

    #[test]
    fn a_pasted_path_loses_its_quotes() {
        assert_eq!(
            typed_path(" \"C:\\My files\\a.bin\" "),
            "C:\\My files\\a.bin"
        );
        assert_eq!(typed_path("/tmp/a.bin\n"), "/tmp/a.bin");
        assert_eq!(typed_path("\"open"), "\"open");
        assert_eq!(typed_path("\""), "\"");
        assert_eq!(typed_path(" \"\" "), "");
    }

    #[test]
    fn a_name_without_a_folder_is_a_file_in_documents() {
        let dir = TestDir::new("paths");
        let file = dir.path().join("a b.txt");
        let quoted = format!(" \"{}\" ", file.display());
        assert_eq!(full_path(&quoted, None).unwrap(), file);
        assert_eq!(full_path("a b.txt", Some(dir.path())).unwrap(), file);
        let error = full_path("a b.txt", None).unwrap_err();
        assert!(error.contains("whole path"), "{error}");
        assert!(full_path(" \"\" ", Some(dir.path())).is_err());
    }

    #[test]
    fn a_new_file_gets_a_free_name_in_a_folder_that_exists() {
        let dir = TestDir::new("names");
        let first = free_name(dir.path(), "report");
        assert_eq!(first, dir.path().join("report.txt"));
        save_new(first, "1").unwrap();
        assert_eq!(
            free_name(dir.path(), "report"),
            dir.path().join("report-2.txt")
        );
        let error = save_new(dir.path().join("typo").join("report.txt"), "2").unwrap_err();
        assert!(error.contains("folder does not exist"), "{error}");
        assert_eq!(dir.files(), 1);
    }
}
