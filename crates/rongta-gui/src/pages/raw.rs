//! Send bytes to the printer as they are: hex, a text, or a file.
//!
//! The page explains every command before anything is sent and lists what
//! [`rongta_escpos::guard`] finds. Data the guard refuses is never sent. Where
//! it wants a confirmation the page asks, and the answer counts only for
//! exactly the bytes and the printer it was asked for.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui;
use egui::RichText;
use rongta_app::net::is_network_printer;
use rongta_escpos::decode::{decode, Kind};
use rongta_escpos::guard::{self, Class, Policy, Report};
use rongta_escpos::EscPos;

use super::codes::holds_wifi_password;
use super::preview::Preview;
use super::text::{problem_ui, push_text};
use super::{main_button, send_button, split, typed_path, PageAction, PageEnv, Worker};

/// Largest file that can be sent.
const MAX_FILE: u64 = 16 * 1024 * 1024;
/// Data up to this size is checked at once, longer data on a thread.
const INLINE_BYTES: usize = 16 * 1024;
/// Commands the list holds. The guard and the preview look at all of them.
const MAX_LISTED: usize = 1_000_000;
/// Findings shown one by one.
const FINDINGS_SHOWN: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    Hex,
    Text,
    File,
}

pub(crate) struct RawPage {
    source: Source,
    hex: String,
    text: String,
    path: String,
    file: Option<LoadedFile>,
    /// Why the last file was not loaded.
    file_problem: Option<String>,
    loading: Worker<LoadedFile>,
    /// What is known about the data that was last checked.
    checked: Option<Checked>,
    checking: Worker<Checked>,
    question: Option<Question>,
    preview: Preview,
}

impl Default for RawPage {
    fn default() -> Self {
        RawPage {
            source: Source::Hex,
            hex: "1B 40 0A".into(),
            text: String::new(),
            path: String::new(),
            file: None,
            file_problem: None,
            loading: Worker::default(),
            checked: None,
            checking: Worker::default(),
            question: None,
            preview: Preview::default(),
        }
    }
}

/// A file as it was when it was read. What is shown is what is sent, even if
/// the file changes afterwards.
struct LoadedFile {
    name: String,
    data: Arc<[u8]>,
}

/// What the page knows about a byte stream.
struct Checked {
    data: Arc<[u8]>,
    /// `None` when the check itself failed. Such data is not sent.
    result: Option<Findings>,
}

struct Findings {
    report: Report,
    /// Offset of each command, up to [`MAX_LISTED`].
    commands: Vec<usize>,
    /// Number of commands in all.
    total: usize,
    /// Another kind of file, for example "a PNG picture".
    other_format: Option<&'static str>,
    private: bool,
}

/// An open question whether to send something unusual.
struct Question {
    data: Arc<[u8]>,
    /// Path of the printer it was asked for.
    printer: String,
    /// The last frame that showed it.
    frame: u64,
}

impl RawPage {
    pub(crate) fn show(&mut self, ui: &mut egui::Ui, env: &PageEnv) -> Vec<PageAction> {
        self.take_dropped_file(ui.ctx(), env);
        if let Some(result) = self.loading.poll() {
            match result {
                Ok(file) => {
                    self.file = Some(file);
                    self.file_problem = None;
                }
                Err(e) => {
                    // The old file must not be sent in place of the new one.
                    self.file = None;
                    self.file_problem = Some(e);
                }
            }
        }
        let mut actions = Vec::new();
        split(
            ui,
            "raw",
            self,
            |ui, page| page.controls(ui, env, &mut actions),
            |ui, page| page.explanation(ui, env),
        );
        actions
    }

    fn controls(&mut self, ui: &mut egui::Ui, env: &PageEnv, actions: &mut Vec<PageAction>) {
        ui.heading("Send raw data");
        ui.label(
            RichText::new(
                "For printer commands from a manual or from another program. The data is sent \
                 as it stands, without a reset before or after it.",
            )
            .weak(),
        );
        ui.horizontal_wrapped(|ui| {
            for (source, name) in [
                (Source::Hex, "Hex"),
                (Source::Text, "Text"),
                (Source::File, "File"),
            ] {
                ui.selectable_value(&mut self.source, source, name);
            }
        });
        ui.add_space(4.0);
        let label = match self.source {
            Source::Hex => {
                self.hex_ui(ui);
                "Send hex"
            }
            Source::Text => {
                self.text_ui(ui);
                "Send text"
            }
            Source::File => {
                self.file_ui(ui, env);
                "Send file"
            }
        };
        ui.add_space(4.0);

        let data = self.data();
        if let Ok(data) = &data {
            self.check(ui.ctx(), env, data);
        }
        // Without something to send there is nothing to ask either.
        let question = self.question.take();
        let network = env.printer.is_some_and(is_network_printer);
        let findings = data.as_ref().ok().and_then(|data| self.findings(data));
        let problem = match (&data, &findings) {
            (Err(e), _) => Some(e.clone()),
            (Ok(_), Some(Some(findings))) => refusal(&findings.report, network),
            (Ok(_), Some(None)) => {
                Some("The data could not be checked, so it cannot be sent.".into())
            }
            (Ok(_), None) => Some("The data is still being checked.".into()),
        };
        if let Some(problem) = &problem {
            problem_ui(ui, problem);
        }
        let findings = findings.flatten();
        if let Some(findings) = findings {
            findings_ui(ui, &findings.report);
        }
        let action = |data: &[u8]| PageAction::Send {
            label: label.into(),
            data: data.into(),
            private: findings.is_some_and(|f| f.private),
        };

        let button = main_button(ui, label);
        let pressed = send_button(ui, env, button, problem.as_deref());
        let (Ok(data), Some(findings), Some(printer), None) =
            (&data, findings, env.printer, &problem)
        else {
            return;
        };
        let frame = ui.ctx().cumulative_frame_nr();
        let mut question = question.filter(|q| {
            // A question that was out of sight does not wait for an answer.
            same(&q.data, data) && q.printer == printer.path && q.frame + 1 >= frame
        });
        if pressed {
            if findings.needs_confirmation() {
                question = Some(Question {
                    data: data.clone(),
                    printer: printer.path.clone(),
                    frame,
                });
            } else {
                actions.push(action(data));
            }
        }
        if let Some(mut open) = question {
            open.frame = frame;
            let asked = ui.scope(|ui| confirmation_ui(ui, env, findings));
            if pressed {
                // In a small window it may be below the lower edge.
                asked.response.scroll_to_me(None);
            }
            match asked.inner {
                Some(true) => actions.push(action(data)),
                Some(false) => {}
                None => self.question = Some(open),
            }
        }
    }

    fn hex_ui(&mut self, ui: &mut egui::Ui) {
        let name = ui.label("Bytes in hex").id;
        ui.add(
            egui::TextEdit::multiline(&mut self.hex)
                .font(egui::TextStyle::Monospace)
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(name);
        ui.label(
            RichText::new("Two digits for each byte, with or without spaces: 1B 40 0A").weak(),
        );
    }

    fn text_ui(&mut self, ui: &mut egui::Ui) {
        let name = ui.label("Text to send").id;
        ui.add(
            egui::TextEdit::multiline(&mut self.text)
                .desired_rows(4)
                .desired_width(f32::INFINITY),
        )
        .labelled_by(name);
        let mut note = "A line feed is added at the end, because the printer prints a line only \
                        when it is complete."
            .to_string();
        if !self.text.is_ascii() {
            note.push_str(
                " Accents and other special characters switch the printer to a code page, which \
                 stays selected until its next reset.",
            );
        }
        ui.label(RichText::new(note).weak());
    }

    fn file_ui(&mut self, ui: &mut egui::Ui, env: &PageEnv) {
        let name = ui.label("File").id;
        let path = ui
            .add(egui::TextEdit::singleline(&mut self.path).desired_width(f32::INFINITY))
            .labelled_by(name);
        let enter = path.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal_wrapped(|ui| {
            let typed = !typed_path(&self.path).is_empty();
            let load = ui
                .add_enabled(typed, egui::Button::new("Load file"))
                .on_disabled_hover_text("Type or paste the path of a file first.");
            if load.clicked() || (enter && typed) {
                let path = PathBuf::from(typed_path(&self.path));
                self.load(ui.ctx(), env, path);
            }
            if self.loading.is_running() {
                ui.spinner();
                ui.label("Reading the file...");
            }
        });
        ui.label(
            RichText::new(
                "Type or paste a path, or drop a file here. Files that a program \
                 printed to a file for this printer can be sent again here.",
            )
            .weak(),
        );
        if let Some(file) = &self.file {
            ui.label(format!(
                "Loaded: {}, {}",
                file.name,
                plural(file.data.len(), "byte")
            ));
        }
    }

    /// Load the first file dropped on the window. A dropped file is meant for
    /// this page even while it shows hex or text.
    fn take_dropped_file(&mut self, ctx: &egui::Context, env: &PageEnv) {
        let dropped = ctx.input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
        if let Some(file) = dropped.first() {
            let path = file.path().to_path_buf();
            self.source = Source::File;
            self.path = path.display().to_string();
            self.load(ctx, env, path);
        }
    }

    fn load(&mut self, ctx: &egui::Context, env: &PageEnv, path: PathBuf) {
        self.file = None;
        self.file_problem = None;
        self.loading
            .start(ctx, env.synchronous, move || LoadedFile::read(&path));
        ctx.request_repaint();
    }

    /// The bytes of the chosen source, or why there are none.
    fn data(&self) -> Result<Arc<[u8]>, String> {
        match self.source {
            Source::Hex => match rongta_app::parse_hex(&self.hex) {
                Ok(bytes) if bytes.is_empty() => Err("Type the bytes to send.".into()),
                Ok(bytes) => Ok(bytes.into()),
                Err(e) => Err(format!("This is not complete hex: {e}.")),
            },
            Source::Text => {
                if self.text.is_empty() {
                    return Err("Type the text to send.".into());
                }
                let mut esc = EscPos::new();
                push_text(&mut esc, &self.text)?;
                Ok(esc.into_bytes().into())
            }
            Source::File => match (&self.file, &self.file_problem) {
                (Some(file), _) => Ok(file.data.clone()),
                (None, Some(problem)) => Err(problem.clone()),
                (None, None) if self.loading.is_running() => Err("Reading the file...".into()),
                (None, None) => Err("Load a file first.".into()),
            },
        }
    }

    /// Have `data` checked unless that is done or under way.
    fn check(&mut self, ctx: &egui::Context, env: &PageEnv, data: &Arc<[u8]>) {
        self.take_check();
        if self.findings(data).is_some() {
            return;
        }
        if data.len() <= INLINE_BYTES {
            self.checking = Worker::default();
            self.checked = Some(Checked::new(data.clone()));
        } else if !self.checking.is_running() {
            // Newer data waits until this is done; it is next then.
            let failed = Checked {
                data: data.clone(),
                result: None,
            };
            let data = data.clone();
            self.checked = Some(failed);
            self.checking
                .start(ctx, env.synchronous, move || Ok(Checked::new(data)));
            self.take_check();
        }
    }

    /// Store the result of a finished check.
    fn take_check(&mut self) {
        if let Some(Ok(checked)) = self.checking.poll() {
            self.checked = Some(checked);
        }
    }

    /// What the check of exactly this data has found: `None` before it is
    /// done, `Some(None)` if it failed.
    fn findings(&self, data: &Arc<[u8]>) -> Option<Option<&Findings>> {
        let checked = self.checked.as_ref()?;
        let waiting = checked.result.is_none() && self.checking.is_running();
        (same(&checked.data, data) && !waiting).then_some(checked.result.as_ref())
    }

    /// What the printer makes of the data: each command and the preview.
    fn explanation(&mut self, ui: &mut egui::Ui, env: &PageEnv) {
        ui.heading("What the printer gets");
        let Ok(data) = self.data() else {
            ui.label("The commands appear here as soon as there is something to send.");
            return;
        };
        if let Some(Some(findings)) = self.findings(&data) {
            commands_ui(ui, &data, findings);
        }
        ui.add_space(8.0);
        self.preview.show(ui, &data, env.width_dots);
    }
}

impl LoadedFile {
    fn read(path: &Path) -> Result<Self, String> {
        let failed = |e: std::io::Error| format!("{} cannot be read: {e}.", path.display());
        let kind = std::fs::metadata(path).map_err(failed)?;
        if kind.is_dir() {
            return Err(format!(
                "{} is a folder. Choose a file in it.",
                path.display()
            ));
        }
        // Reading a pipe or a device could wait for ever.
        if !kind.is_file() {
            return Err(format!("{} is not a normal file.", path.display()));
        }
        let mut data = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_FILE + 1).read_to_end(&mut data))
            .map_err(failed)?;
        if data.is_empty() {
            return Err(format!("{} is empty.", path.display()));
        }
        if data.len() as u64 > MAX_FILE {
            return Err(format!(
                "{} is larger than {} MB, which is too much for a receipt printer.",
                path.display(),
                MAX_FILE / 1024 / 1024
            ));
        }
        let name = path.file_name().unwrap_or(path.as_os_str());
        Ok(LoadedFile {
            name: name.to_string_lossy().into_owned(),
            data: data.into(),
        })
    }
}

impl Checked {
    fn new(data: Arc<[u8]>) -> Self {
        let mut commands = Vec::new();
        let mut total = 0;
        for command in decode(&data) {
            total += 1;
            if commands.len() < MAX_LISTED {
                commands.push(command.offset);
            }
        }
        let result = Some(Findings {
            report: guard::inspect(&data),
            commands,
            total,
            other_format: other_format(&data),
            private: holds_wifi_password(&data),
        });
        Checked { data, result }
    }
}

impl Findings {
    fn needs_confirmation(&self) -> bool {
        self.other_format.is_some() || self.report.policy() >= Policy::Confirm
    }
}

/// The same bytes. The pointers are equal for a loaded file, which saves
/// comparing megabytes in every frame.
fn same(a: &Arc<[u8]>, b: &Arc<[u8]>) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

/// Files that people drop here by mistake, by their first bytes.
fn other_format(data: &[u8]) -> Option<&'static str> {
    [
        (&b"\x89PNG"[..], "a PNG picture"),
        (b"\xFF\xD8\xFF", "a JPEG picture"),
        (b"GIF8", "a GIF picture"),
        (b"%PDF", "a PDF document"),
        (b"PK\x03\x04", "a ZIP archive or an Office document"),
        (b"MZ", "a Windows program"),
    ]
    .into_iter()
    .find(|(start, _)| data.starts_with(start))
    .map(|(_, name)| name)
}

/// Why this data is not sent at all, if so.
fn refusal(report: &Report, network: bool) -> Option<String> {
    let text = if report.has(Class::Forbidden) {
        "The data contains a command for other printer models that must not reach this printer. \
         It cannot be sent."
    } else if report.has(Class::Unfinished) {
        "The data ends in the middle of a command. The printer would wait for the rest and take \
         it from the next receipt. Complete the last command or remove it."
    } else if network && report.has(Class::Configuration) {
        "The data changes the printer's settings. Wrongta does that only over USB, because a \
         wrong network setting would cut this connection. Connect the printer by USB."
    } else if report.policy() == Policy::Refuse {
        "The data contains a command that must not reach this printer. It cannot be sent."
    } else {
        return None;
    };
    Some(text.into())
}

/// What happens if data with such a finding is sent.
fn consequence(class: Class) -> &'static str {
    match class {
        Class::Configuration => {
            "It changes the settings stored in the printer. They stay changed when it is \
             switched off and on. Print a self-test page first, it lists the current ones."
        }
        Class::NvWrite => {
            "It writes the printer's permanent memory, for example the stored logos. What was \
             there before is lost."
        }
        Class::RealTime => {
            "It has a command that the printer carries out at once, ahead of everything that is \
             waiting. It can open the cash drawer, discard waiting receipts or switch the \
             printer off."
        }
        Class::StopsListening => {
            "It makes the printer ignore everything after it, the next receipts included. If \
             that happens, switch the printer off and on."
        }
        _ => "It has a command with an unusual effect.",
    }
}

/// Everything the guard has found, with the place in the data.
fn findings_ui(ui: &mut egui::Ui, report: &Report) {
    let findings = report.findings();
    for finding in findings.iter().take(FINDINGS_SHOWN) {
        let colour = policy_colour(ui, finding.class.policy());
        ui.colored_label(
            colour,
            format!(
                "At byte {}, {}: {}",
                finding.offset,
                finding.class.label(),
                finding.detail
            ),
        );
    }
    let more = findings.len().saturating_sub(FINDINGS_SHOWN) + report.omitted();
    if more > 0 {
        ui.label(format!("and {more} more"));
    }
}

/// Ask before sending. `Some(true)` is yes, `Some(false)` no.
fn confirmation_ui(ui: &mut egui::Ui, env: &PageEnv, findings: &Findings) -> Option<bool> {
    let mut answer = None;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.strong(format!("Send this to {}?", env.printer_name));
        if let Some(format) = findings.other_format {
            ui.label(format!(
                "The file looks like {format} and not like data for a receipt printer. The \
                 printer would print many lines of random characters. Print pictures as an image, \
                 and documents from the program they belong to."
            ));
        }
        let mut classes: Vec<Class> = Vec::new();
        for finding in findings.report.with_policy(Policy::Confirm) {
            if !classes.contains(&finding.class) {
                classes.push(finding.class);
                ui.label(consequence(finding.class));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if send_button(ui, env, egui::Button::new("Send anyway"), None) {
                answer = Some(true);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    answer
}

fn policy_colour(ui: &egui::Ui, policy: Policy) -> egui::Color32 {
    match policy {
        Policy::Refuse => ui.visuals().error_fg_color,
        Policy::Warn | Policy::Confirm => ui.visuals().warn_fg_color,
        Policy::Send => ui.visuals().text_color(),
    }
}

/// The commands one by one. Only the visible rows are decoded.
fn commands_ui(ui: &mut egui::Ui, data: &[u8], findings: &Findings) {
    ui.label(format!(
        "{} in {}. The number in front is the place in the data.",
        plural(findings.total, "command"),
        plural(data.len(), "byte")
    ));
    let height = ui.text_style_height(&egui::TextStyle::Body);
    egui::ScrollArea::vertical()
        .id_salt("commands")
        .max_height((ui.clip_rect().height() * 0.4).max(120.0))
        .auto_shrink([false, true])
        .show_rows(ui, height, findings.commands.len(), |ui, rows| {
            for &offset in &findings.commands[rows] {
                // Commands do not depend on those before them, so decoding
                // can start at any of them.
                let Some(command) = data.get(offset..).and_then(|rest| decode(rest).next()) else {
                    continue;
                };
                let text = match command.kind {
                    // The notation escapes the apostrophe, which needs none here.
                    Kind::Text(_) => {
                        format!("{offset}: text {}", command.notation().replace("\\'", "'"))
                    }
                    _ => format!("{offset}: {} ({})", command.describe(), command.notation()),
                };
                let colour = match guard::classify(&command) {
                    Some(class) => policy_colour(ui, class.policy()),
                    None => ui.visuals().text_color(),
                };
                // Truncated labels show the whole text on hover.
                ui.add(egui::Label::new(RichText::new(text).color(colour)).truncate());
            }
        });
    if findings.total > findings.commands.len() {
        ui.label(format!(
            "The list stops after {}.",
            plural(findings.commands.len(), "command")
        ));
    }
}

fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::testing::{assert_nothing_is_cut_off, sent, Fixture, User};
    use rongta_escpos::rp332;

    /// A folder for test files that is removed at the end.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let name = format!("rongta-raw-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn file(&self, name: &str, data: &[u8]) -> PathBuf {
            let path = self.0.join(name);
            std::fs::write(&path, data).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Debug)]
    struct Dropped(PathBuf);

    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &Path {
            &self.0
        }
        fn bytes(&self) -> Result<Vec<u8>, String> {
            panic!("the page should use the path")
        }
    }

    fn hex(data: &[u8]) -> String {
        data.iter().map(|b| format!("{b:02X} ")).collect()
    }

    fn page(data: &[u8]) -> RawPage {
        RawPage {
            hex: hex(data),
            ..RawPage::default()
        }
    }

    /// Whether the main button is on, and all texts on the page.
    fn state(
        user: &User,
        button: &str,
        draw: &mut dyn FnMut(&mut egui::Ui) -> Vec<PageAction>,
    ) -> (bool, String) {
        let widgets = user.look(draw);
        let on = widgets.iter().any(|w| w.name == button && w.enabled);
        let names: Vec<String> = widgets.into_iter().map(|w| w.name).collect();
        (on, names.join("\n"))
    }

    #[test]
    fn hex_is_explained_and_sent() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let mut page = RawPage::default();
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        let (on, text) = state(&user, "Send hex", &mut draw);
        assert!(on);
        assert!(text.contains("2 commands in 3 bytes"), "{text}");
        assert!(text.contains("0: reset all modes (ESC @)"), "{text}");
        assert!(text.contains("2: print the line and feed (LF)"), "{text}");
        assert_eq!(
            sent(&user.click("Send hex", &mut draw)),
            ("Send hex", &b"\x1B@\n"[..], false)
        );
        user.fill("Bytes in hex", "49 27 6D", &mut draw);
        let (_, text) = state(&user, "Send hex", &mut draw);
        assert!(text.contains("0: text \"I'm\""), "{text}");
        user.fill("Bytes in hex", "48 69 0A 1D 56 1", &mut draw);
        let (on, text) = state(&user, "Send hex", &mut draw);
        assert!(!on && text.contains("odd number of digits"), "{text}");
        user.fill("Bytes in hex", "", &mut draw);
        let (on, text) = state(&user, "Send hex", &mut draw);
        assert!(!on && text.contains("Type the bytes to send."), "{text}");
    }

    /// The button once sent the text of another part of the tab.
    #[test]
    fn send_text_sends_the_text_next_to_it_with_a_line_feed() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let mut page = RawPage::default();
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.click("Text", &mut draw);
        assert!(!user.find("Send text", &mut draw).unwrap().enabled);
        user.fill("Text to send", "One\nTwo", &mut draw);
        assert_eq!(
            sent(&user.click("Send text", &mut draw)),
            ("Send text", &b"One\nTwo\n"[..], false)
        );
        user.fill("Text to send", "One\n", &mut draw);
        assert_eq!(sent(&user.click("Send text", &mut draw)).1, b"One\n");
        user.fill("Text to send", "5 \u{20ac}", &mut draw);
        let actions = user.click("Send text", &mut draw);
        assert!(sent(&actions).1.ends_with(b"\xD5\n"), "{actions:?}");
        user.fill("Text to send", "\u{8336}", &mut draw);
        let (on, text) = state(&user, "Send text", &mut draw);
        assert!(!on && text.contains("U+8336"), "{text}");
    }

    #[test]
    fn refused_data_is_never_sent() {
        let mut fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        for (data, why) in [
            (&b"Hi\n\x1Fw\x01\x02"[..], "must not reach this printer"),
            (b"Hi\n\x1Ba", "ends in the middle of a command"),
            (b"\x1D(k\xFF\xFFabc", "ends in the middle of a command"),
        ] {
            let mut page = page(data);
            let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
            let (on, text) = state(&user, "Send hex", &mut draw);
            assert!(!on && text.contains(why), "{text}");
            assert!(text.contains("At byte "), "{text}");
        }
        // Settings go over USB only.
        let settings = rp332::alarm_beep(true);
        fixture.printer.port_name = "tcp:192.0.2.7:9100".into();
        assert!(is_network_printer(&fixture.printer));
        let mut page = page(&settings);
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        let (on, text) = state(&user, "Send hex", &mut draw);
        assert!(!on && text.contains("only over USB"), "{text}");
    }

    #[test]
    fn unusual_data_needs_a_second_answer() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        for (data, why) in [
            (&rp332::alarm_beep(true)[..], "changes the settings stored"),
            (b"\x1B=\x00", "ignore everything after it"),
            (b"\x10\x14\x01\x00\x01", "carries out at once"),
        ] {
            let mut page = page(data);
            let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
            assert!(!state(&user, "Send hex", &mut draw).1.contains(why));
            assert_eq!(user.click("Send hex", &mut draw), []);
            let (_, text) = state(&user, "Send hex", &mut draw);
            assert!(text.contains("Send this to Demo printer?"), "{text}");
            assert!(text.contains(why), "{text}");
            assert_eq!(user.click("Cancel", &mut draw), []);
            assert!(user.find("Send anyway", &mut draw).is_none());
            assert_eq!(user.click("Send hex", &mut draw), []);
            let actions = user.click("Send anyway", &mut draw);
            assert_eq!(sent(&actions), ("Send hex", data, false));
            // One answer is good for one transfer.
            assert!(user.find("Send anyway", &mut draw).is_none());
        }
    }

    #[test]
    fn an_answer_counts_only_for_what_was_asked() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let mut page = page(&rp332::alarm_beep(true));
        let ask = |page: &mut RawPage| {
            let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
            user.click("Send hex", &mut draw);
            assert!(user.find("Send anyway", &mut draw).is_some());
        };
        let asks = |page: &mut RawPage, fixture: &Fixture| {
            let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
            user.find("Send anyway", &mut draw).is_some()
        };

        ask(&mut page);
        page.hex = hex(&rp332::alarm_beep(false));
        assert!(!asks(&mut page, &fixture), "other data");

        ask(&mut page);
        let mut other = Fixture::default();
        other.printer.path.push('x');
        assert!(!asks(&mut page, &other), "another printer");

        ask(&mut page);
        // The user looks at another page in between.
        user.look(&mut |_| Vec::new());
        assert!(!asks(&mut page, &fixture), "not in view");

        ask(&mut page);
        assert!(asks(&mut page, &fixture));
        page.source = Source::Text;
        assert!(!asks(&mut page, &fixture), "another source");
    }

    #[test]
    fn a_warning_does_not_hold_up_the_data() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let data = b"\x1B\xFEHi\n";
        assert_eq!(guard::inspect(data).policy(), Policy::Warn);
        let mut page = page(data);
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        let (_, text) = state(&user, "Send hex", &mut draw);
        assert!(text.contains("At byte 0, unknown command"), "{text}");
        assert_eq!(sent(&user.click("Send hex", &mut draw)).1, data);
    }

    #[test]
    fn a_file_is_loaded_from_a_quoted_path_or_dropped() {
        let folder = Folder::new("files");
        let receipt = folder.file("my receipt.bin", b"\x1B@Hello\n");
        let wifi = folder.file("wifi.bin", b"WIFI:T:WPA;S:a;P:secret;;\n");
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let mut page = RawPage {
            path: format!("\"{}\"", receipt.display()),
            ..RawPage::default()
        };
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        user.click("File", &mut draw);
        let (on, text) = state(&user, "Send file", &mut draw);
        assert!(!on && text.contains("Load a file first."), "{text}");
        user.click("Load file", &mut draw);
        let (_, text) = state(&user, "Send file", &mut draw);
        assert!(text.contains("Loaded: my receipt.bin, 8 bytes"), "{text}");
        // What was shown is sent, not what the file holds by now.
        std::fs::write(&receipt, b"other").unwrap();
        assert_eq!(
            sent(&user.click("Send file", &mut draw)),
            ("Send file", &b"\x1B@Hello\n"[..], false)
        );

        user.click("Hex", &mut draw);
        let input = egui::RawInput {
            dropped_files: vec![Arc::new(Dropped(wifi))],
            ..Default::default()
        };
        user.frame(input, &mut draw);
        let actions = user.click("Send file", &mut draw);
        // A password in the data keeps it out of the log.
        assert_eq!(
            sent(&actions),
            ("Send file", &b"WIFI:T:WPA;S:a;P:secret;;\n"[..], true)
        );
    }

    #[test]
    fn unsuitable_files_are_explained() {
        let folder = Folder::new("unsuitable");
        let good = folder.file("good.bin", b"Hello\n");
        let empty = folder.file("empty.bin", b"");
        let large = folder.0.join("large.bin");
        File::create(&large).unwrap().set_len(MAX_FILE + 1).unwrap();
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let mut page = RawPage {
            source: Source::File,
            ..RawPage::default()
        };
        let mut load = |path: &Path| {
            page.path = path.display().to_string();
            let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
            user.click("Load file", &mut draw);
            state(&user, "Send file", &mut draw)
        };
        for (path, why) in [
            (&folder.0, "is a folder"),
            (&empty, "is empty"),
            (&large, "larger than 16 MB"),
            (&folder.0.join("missing.bin"), "cannot be read"),
        ] {
            assert!(load(&good).0);
            // The file from before must not stay behind the button.
            let (on, text) = load(path);
            assert!(!on && text.contains(why), "{text}");
        }

        let picture = folder.file("photo.png", b"\x89PNG\r\n\x1A\n1234");
        assert!(load(&picture).0);
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        assert_eq!(user.click("Send file", &mut draw), []);
        let (_, text) = state(&user, "Send file", &mut draw);
        assert!(text.contains("looks like a PNG picture"), "{text}");
    }

    #[test]
    fn long_data_is_checked_in_the_background_before_it_can_be_sent() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        // Many short commands, and the one that matters at the very end.
        let mut data = b"\x1BE\x01a\n".repeat(30_000);
        data.extend(b"\x1B=\x00");
        let mut page = RawPage {
            source: Source::File,
            file: Some(LoadedFile {
                name: "long.bin".into(),
                data: data.clone().into(),
            }),
            ..RawPage::default()
        };
        let mut draw = |ui: &mut egui::Ui| {
            let mut env = fixture.env();
            env.synchronous = false;
            page.show(ui, &env)
        };
        let (on, text) = state(&user, "Send file", &mut draw);
        assert!(!on && text.contains("still being checked"), "{text}");
        let start = std::time::Instant::now();
        let (_, text) = loop {
            let now = state(&user, "Send file", &mut draw);
            if now.0 {
                break now;
            }
            assert!(start.elapsed().as_secs() < 30, "{}", now.1);
            std::thread::yield_now();
        };
        assert!(text.contains("90001 commands in 150003 bytes"), "{text}");
        assert!(
            text.contains("At byte 150000, makes the printer ignore"),
            "{text}"
        );
        // Only the rows in view exist.
        assert!(text.lines().count() < 100, "{}", text.lines().count());
        assert_eq!(user.click("Send file", &mut draw), []);
        let actions = user.click("Send anyway", &mut draw);
        assert_eq!(sent(&actions).1, data);
    }

    #[test]
    fn data_that_cannot_be_checked_is_not_sent() {
        let fixture = Fixture::default();
        let user = User::new(1000.0, 1000.0);
        let data: Arc<[u8]> = vec![b'a'; INLINE_BYTES + 1].into();
        let mut page = RawPage {
            source: Source::File,
            file: Some(LoadedFile {
                name: "a".into(),
                data: data.clone(),
            }),
            // What a check that panicked leaves behind.
            checked: Some(Checked { data, result: None }),
            ..RawPage::default()
        };
        let mut draw = |ui: &mut egui::Ui| page.show(ui, &fixture.env());
        let (on, text) = state(&user, "Send file", &mut draw);
        assert!(!on && text.contains("could not be checked"), "{text}");
    }

    #[test]
    fn everything_fits_a_narrow_area() {
        let fixture = Fixture::default();
        let mut data = rp332::alarm_beep(true);
        data.extend(b"A long line of text that goes on and on and on.\n".repeat(20));
        for source in [Source::Hex, Source::Text, Source::File] {
            let mut page = RawPage {
                source,
                text: "Caf\u{e9} \u{8336}".into(),
                file: Some(LoadedFile {
                    name: "a file with a rather long name for a narrow window.bin".into(),
                    data: data.clone().into(),
                }),
                ..page(&data)
            };
            assert_nothing_is_cut_off(&mut |ui| {
                let env = fixture.env();
                page.question = page.data().ok().map(|data| Question {
                    data,
                    printer: fixture.printer.path.clone(),
                    frame: ui.ctx().cumulative_frame_nr(),
                });
                page.show(ui, &env)
            });
        }
    }
}
