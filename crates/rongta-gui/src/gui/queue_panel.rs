//! The Windows queue settings tab: settings that Windows keeps with a queue.

#[cfg(windows)]
use std::path::PathBuf;

use eframe::egui;
use egui::RichText;

use rongta_app::LogEntry;
use rongta_driver::queues::{queues_of_printer, QueueInfo};
use rongta_usb::UsbPrinter;

use super::jobs::{JobKey, JobOutput};
use super::printers::EditOwner;
use super::style::{error_ui, ERROR, SUCCESS, WARNING};
use super::RongtaGui;

/// How the window reads and writes the settings of Windows print queues. The
/// tests replace it, because Windows' own queues exist only on Windows.
pub(super) trait QueueAccess: Send + Sync {
    /// The Rongta print queues as Windows has them now.
    fn list(&self) -> Result<Vec<QueueInfo>, String>;
    fn read(&self, queue: &str) -> Result<QueueView, String>;
    /// Write `edits` for this user, or with administrator rights for every
    /// user.
    fn write(
        &self,
        queue: &str,
        edits: &[(&'static str, String)],
        every_user: bool,
    ) -> Result<(), String>;
}

/// The print queues of this computer.
pub(super) struct WindowsQueues;

impl QueueAccess for WindowsQueues {
    fn list(&self) -> Result<Vec<QueueInfo>, String> {
        list_rongta_queue_infos()
    }

    fn read(&self, queue: &str) -> Result<QueueView, String> {
        read_queue_view(queue)
    }

    fn write(
        &self,
        queue: &str,
        edits: &[(&'static str, String)],
        every_user: bool,
    ) -> Result<(), String> {
        if every_user {
            write_queue_for_everyone(queue, edits)
        } else {
            write_queue_for_me(queue, edits)
        }
    }
}

/// The Windows settings of one Rongta print queue, as Windows has them.
#[derive(Clone)]
pub(super) struct QueueView {
    pub(super) queue: String,
    /// This user's own print ticket settings (`GetPrinter` level 9, else
    /// the default).
    pub(super) ticket: rongta_app::queue::QueueSettings,
    /// The queue's default for every user (`GetPrinter` level 8), read
    /// apart so a save for every user is checked against it.
    pub(super) default: Result<rongta_app::queue::QueueSettings, String>,
    pub(super) props: Result<rongta_app::printer_props::PrinterProps, String>,
}

impl QueueView {
    /// The current option of a setting in the scope shown.
    fn current(&self, id: &str, every_user: bool) -> Option<&str> {
        if rongta_app::printer_props::is_printer_property(id) {
            self.props.as_ref().ok()?.value(id)
        } else {
            self.ticket_for(every_user).ok()?.selected(id)
        }
    }

    /// Whether the queue has this setting with this option. True as well
    /// when the settings could not be read, because nothing speaks against
    /// it then.
    fn offers(&self, id: &str, option: &str, every_user: bool) -> bool {
        if rongta_app::printer_props::is_printer_property(id) {
            return true;
        }
        self.ticket_for(every_user).map_or(true, |ticket| {
            ticket
                .features
                .iter()
                .any(|f| f.id == id && f.options.iter().any(|o| o.name == option))
        })
    }

    /// The print ticket settings of the scope shown: this user's own or the
    /// default for every user.
    fn ticket_for(&self, every_user: bool) -> Result<&rongta_app::queue::QueueSettings, &str> {
        if every_user {
            self.default.as_ref().map_err(String::as_str)
        } else {
            Ok(&self.ticket)
        }
    }
}

/// The Windows queue alone stores these settings. The Settings tab matches
/// the printer selected in the list on the left to its queue by USB port.
/// The tab has no separate queue selector.
#[derive(Default)]
pub(super) struct QueuePanel {
    /// The selected printer's queue (`None`: not read yet, `Ok(None)`: the
    /// printer has no Windows print queue, or no printer is selected).
    pub(super) queue: Option<Result<Option<String>, String>>,
    /// The printer's other queues on the same port, if Windows has more
    /// than one (the first is shown).
    others: Vec<String>,
    pub(super) view: Option<Result<QueueView, String>>,
    /// Show and edit the default for every user (true) or this user's own
    /// settings (false).
    pub(super) every_user: bool,
    /// Changes not written yet: setting id, option name.
    pub(super) edits: Vec<(&'static str, String)>,
    /// The outcome of the last save, kept in the panel: text and success.
    pub(super) status: Option<(String, bool)>,
}

impl QueuePanel {
    pub(super) fn edit(&self, id: &str) -> Option<&str> {
        self.edits
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, o)| o.as_str())
    }

    /// Record `option` for `id`, or forget the change when it is the
    /// queue's `current` option.
    pub(super) fn set_edit(&mut self, id: &'static str, option: String, current: Option<&str>) {
        self.edits.retain(|(i, _)| *i != id);
        if current != Some(option.as_str()) {
            self.edits.push((id, option));
        }
    }

    /// Compare the changes with the values shown now: a change that is the
    /// current value already is none, and one that this queue does not offer
    /// cannot be saved.
    fn drop_settled_edits(&mut self) {
        let Some(Ok(view)) = &self.view else {
            return;
        };
        let every_user = self.every_user;
        self.edits.retain(|(id, option)| {
            view.current(id, every_user) != Some(option.as_str())
                && view.offers(id, option, every_user)
        });
    }

    fn has_property_edits(&self) -> bool {
        self.edits
            .iter()
            .any(|(id, _)| rongta_app::printer_props::is_printer_property(id))
    }
}

/// What a queue job produced.
pub(super) struct QueueOutcome {
    /// [`RongtaGui::queues_generation`] when the job started.
    pub(super) generation: u64,
    /// The port name of the printer the job ran for. The panel takes the
    /// outcome only while that printer is still the one selected.
    pub(super) port: String,
    /// The printer's queue as read (a refresh only).
    pub(super) queue: Option<Result<Option<String>, String>>,
    /// The printer's other queues on the same port (a refresh only).
    pub(super) others: Vec<String>,
    /// The Rongta queues as Windows listed them (the printer list takes
    /// their current names from them too).
    pub(super) queues: Option<Vec<QueueInfo>>,
    /// The queue a save wrote to (a save only).
    pub(super) saved: Option<String>,
    pub(super) view: Option<Result<QueueView, String>>,
    /// Text for the toast and the log, and whether it is a success.
    pub(super) message: Option<(String, bool)>,
    /// Only matching options from a successful write can be cleared.
    pub(super) written: Vec<(&'static str, String)>,
}

fn read_queue_view(queue: &str) -> Result<QueueView, String> {
    Ok(QueueView {
        queue: queue.to_string(),
        ticket: rongta_app::queue::read(queue)?,
        default: rongta_app::queue::read_scope(queue, rongta_app::queue::Scope::AllUsers),
        props: rongta_app::printer_props::read(queue),
    })
}

/// The queue the Windows queue settings tab shows for `printer`: its own
/// first queue (by its USB port, never by name), and its other queues on
/// the same port. `None` when the printer has no Windows print queue.
pub(super) fn queue_of_printer(
    queues: &[QueueInfo],
    printer: &UsbPrinter,
) -> (Option<String>, Vec<String>) {
    let mut names = own_queue_names(queues, printer).into_iter();
    let first = names.next();
    (first, names.collect())
}

/// The names of the Rongta queues that print to `printer` (by its Windows
/// USB port, never by name), as Windows has them in `queues`.
pub(super) fn own_queue_names(queues: &[QueueInfo], printer: &UsbPrinter) -> Vec<String> {
    queues_of_printer(queues, printer)
        .into_iter()
        .map(|q| q.name.clone())
        .collect()
}

#[cfg(windows)]
pub(super) fn list_rongta_queue_infos() -> Result<Vec<QueueInfo>, String> {
    rongta_driver::install::list_queue_infos()
}

#[cfg(not(windows))]
pub(super) fn list_rongta_queue_infos() -> Result<Vec<QueueInfo>, String> {
    Err("Windows print queues exist only on Windows".into())
}

/// Changes that the queue does not show after a write, read back by this
/// program itself: print ticket settings from the scope written (this
/// user's own, or the queue's default for every user, `GetPrinter` level
/// 8), printer properties from the queue. Nothing is taken on the word of
/// the elevated wrongta-tool.
fn not_taken_in(
    view: &QueueView,
    wanted: &[(&'static str, String)],
    every_user: bool,
) -> Vec<String> {
    let whose = if every_user {
        "the default for every user"
    } else {
        "your own settings"
    };
    wanted
        .iter()
        .filter_map(|(id, want)| {
            let got = if rongta_app::printer_props::is_printer_property(id) {
                match &view.props {
                    Ok(p) => p.value(id).unwrap_or("(missing)").to_string(),
                    Err(e) => format!("(cannot read it: {e})"),
                }
            } else {
                match view.ticket_for(every_user) {
                    Ok(t) => t.selected(id).unwrap_or("(missing)").to_string(),
                    Err(e) => format!("(cannot read {whose}: {e})"),
                }
            };
            (got != *want).then(|| format!("{id}: asked {want}, {whose} has {got}"))
        })
        .collect()
}

/// Write `edits` (print ticket settings only) for this user.
fn write_queue_for_me(queue: &str, edits: &[(&'static str, String)]) -> Result<(), String> {
    let wanted: Vec<(&str, &str)> = edits.iter().map(|(i, o)| (*i, o.as_str())).collect();
    rongta_app::queue::write(queue, rongta_app::queue::Scope::CurrentUser, &wanted).map(|_| ())
}

fn queue_tool_args(queue: &str, edits: &[(&'static str, String)]) -> Vec<String> {
    let mut args = vec!["queue-settings".to_owned()];
    for (id, option) in edits {
        args.push("--set".to_owned());
        args.push(format!("{id}={option}"));
    }
    // The separator keeps a leading hyphen in the queue name literal.
    args.extend(["--all-users".to_owned(), "--".to_owned(), queue.to_owned()]);
    args
}

/// Save queue changes for every user through the installed command line tool.
fn write_queue_for_everyone(queue: &str, edits: &[(&'static str, String)]) -> Result<(), String> {
    let args = queue_tool_args(queue, edits);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match rongta_app::elevate::run_elevated(&args)? {
        (0, _) => Ok(()),
        (code, exe) => Err(queue_tool_error(code, &exe, &args)),
    }
}

fn queue_tool_error(code: u32, exe: &str, args: &[&str]) -> String {
    fn literal(value: &str) -> String {
        // PowerShell treats some typographic quotes as delimiters, so insert them by code point.
        let mut quoted = String::from("'");
        let mut expression = false;
        for ch in value.chars() {
            match ch {
                '\'' => quoted.push_str("''"),
                '\u{2018}'..='\u{201b}' => {
                    quoted.push_str(&format!("' + [char]{} + '", ch as u32));
                    expression = true;
                }
                _ => quoted.push(ch),
            }
        }
        quoted.push('\'');
        if expression {
            format!("({quoted})")
        } else {
            quoted
        }
    }

    let mut command = format!("& {}", literal(exe));
    for arg in args {
        command.push(' ');
        command.push_str(&literal(arg));
    }
    format!(
        "The queue settings tool exited with code {code}. To see the reason, run this command \
         in PowerShell as administrator.\n\n{command}"
    )
}

/// Read the queue again. Unsaved changes stay.
fn reload_button(ui: &mut egui::Ui, busy: bool) -> bool {
    ui.add_enabled(!busy, egui::Button::new("Reload"))
        .on_hover_text("Reads the queue from Windows again. Your unsaved changes are kept.")
        .clicked()
}

/// The name of a queue setting, with its explanation on hover. Returns the
/// label's id, which names the control beside it for screen readers.
fn setting_name(ui: &mut egui::Ui, label: &str, id: &str) -> egui::Id {
    let response = ui.label(label);
    let name = response.id;
    if let Some(def) = rongta_settings::def(id) {
        response.on_hover_text(def.help);
    }
    name
}

/// Below this width a control goes under its name.
const STACK_BELOW: f32 = 460.0;

/// A table of names and controls, or in a narrow page a list in which every
/// control stands under its name.
struct Rows {
    stacked: bool,
}

impl Rows {
    /// The control that belongs to the name added before it, as wide as this
    /// passes on at most.
    fn control(&self, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, f32)) {
        if self.stacked {
            let width = ui.available_width();
            add(ui, width.min(280.0));
            ui.add_space(4.0);
        } else {
            add(ui, 280.0);
            ui.end_row();
        }
    }
}

fn setting_table(ui: &mut egui::Ui, name: &str, add: impl FnOnce(&mut egui::Ui, &Rows)) {
    let stacked = ui.available_width() < STACK_BELOW;
    if stacked {
        add(ui, &Rows { stacked });
    } else {
        egui::Grid::new(name)
            .num_columns(2)
            .spacing([24.0, 6.0])
            .show(ui, |ui| add(ui, &Rows { stacked }));
    }
}

/// Open the Windows printer properties of `queue` (printui.dll).
#[cfg(windows)]
fn open_printer_properties(queue: &str) -> Result<(), String> {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    if queue.contains('"') || queue.chars().any(char::is_control) {
        return Err("this queue name cannot be passed to the printer properties".into());
    }
    let mut buf = [0u16; 260];
    // SAFETY: the buffer holds 260 units.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("cannot find the Windows system folder".into());
    }
    let system = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    std::process::Command::new(system.join("rundll32.exe"))
        .args(["printui.dll,PrintUIEntry", "/p", "/n"])
        .arg(queue)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot open the printer properties: {e}"))
}

impl RongtaGui {
    /// Read the queue of the printer selected on the left (by its USB
    /// port, from a fresh list of the Rongta queues) and its settings.
    pub(super) fn queue_refresh(&mut self) {
        let Some(printer) = self.app.selected_printer().cloned() else {
            if self.queue_panel.edits.is_empty() {
                self.queue_panel.queue = Some(Ok(None));
                self.queue_panel.view = None;
                self.queue_panel.others.clear();
            }
            return;
        };
        let Some(access) = self.queue_access.clone() else {
            self.queue_panel.queue = Some(Err("Demo mode: no Windows print queues.".into()));
            return;
        };
        let generation = self.queues_generation;
        let result = self
            .jobs
            .start(JobKey::Queue, "Reading the queue settings", move || {
                let infos = access.list();
                let queues = infos.as_ref().ok().cloned();
                let (queue, others) = match &infos {
                    Ok(infos) => {
                        let (first, others) = queue_of_printer(infos, &printer);
                        (Ok(first), others)
                    }
                    Err(e) => (Err(e.clone()), Vec::new()),
                };
                let view = match &queue {
                    Ok(Some(name)) => Some(access.read(name)),
                    _ => None,
                };
                JobOutput::Queue(QueueOutcome {
                    generation,
                    port: printer.port_name.clone(),
                    queue: Some(queue),
                    others,
                    queues,
                    saved: None,
                    view,
                    message: None,
                    written: Vec::new(),
                })
            });
        if let Err(e) = result {
            if !self.jobs.is_running(&JobKey::Queue) {
                self.queue_read_failed(&e);
            }
            self.toast(e, false);
        }
    }

    /// Fill in `settings` (setting id, option name) as changes that are not
    /// saved. What the queue does not offer is dropped, at the latest when its
    /// settings have been read.
    pub(super) fn load_queue_settings(&mut self, settings: Vec<(&'static str, String)>) {
        if self.queue_access.is_none() {
            self.toast("Demo mode: no Windows print queues.", false);
            return;
        }
        if let Err(e) = self.app.require_printer() {
            self.toast(e, false);
            return;
        }
        let panel = &mut self.queue_panel;
        for (id, option) in settings {
            panel.set_edit(id, option, None);
        }
        panel.drop_settled_edits();
        self.toast(
            "The Windows queue settings are filled in. Save them there to \
             keep them.",
            true,
        );
    }

    /// Keep the reason when the queue could not be read at all. Without it
    /// the pages would start the same read again in every frame.
    pub(super) fn queue_read_failed(&mut self, error: &str) {
        if self.queue_panel.queue.is_none() {
            self.queue_panel.queue = Some(Err(error.to_string()));
        }
    }

    /// Write the pending changes, for this user or (as administrator) for
    /// every user, then read the queue back.
    pub(super) fn queue_save(&mut self) {
        let every_user = self.queue_panel.every_user;
        let Some(Ok(view)) = &self.queue_panel.view else {
            return;
        };
        let queue = view.queue.clone();
        let edits = self.queue_panel.edits.clone();
        if edits.is_empty() {
            return;
        }
        // The queue shown is always the selected printer's.
        let Some(printer) = self.app.selected_printer().cloned() else {
            return;
        };
        let Some(access) = self.queue_access.clone() else {
            return;
        };
        if !every_user && self.queue_panel.has_property_edits() {
            self.report_error(
                "Cash drawer and panel buttons belong to the queue for every user: use Save for \
                 every user",
            );
            return;
        }
        let generation = self.queues_generation;
        // The window waits for a save: closing it in the middle would ask
        // about changes that are being stored.
        let result =
            self.jobs
                .start_must_finish(JobKey::Queue, "Saving the queue settings", move || {
                    let port = printer.port_name.clone();
                    // Queues can be renamed or moved to another port in Windows
                    // at any time. The name shown may then belong to the queue of
                    // another printer.
                    let refused = match access.list() {
                        Err(e) => Some(format!(
                        "Nothing was saved, because the Windows print queues could not be read: {e}"
                    )),
                        Ok(infos) if !own_queue_names(&infos, &printer).contains(&queue) => {
                            Some(format!(
                            "Nothing was saved, because the Windows queue {queue} no longer prints \
                             to this printer. Press Reload, check your changes and save again."
                        ))
                        }
                        Ok(_) => None,
                    };
                    if let Some(message) = refused {
                        return JobOutput::Queue(QueueOutcome {
                            generation,
                            port,
                            queue: None,
                            others: Vec::new(),
                            queues: None,
                            saved: Some(queue),
                            view: None,
                            message: Some((message, false)),
                            written: Vec::new(),
                        });
                    }
                    let written = access.write(&queue, &edits, every_user);
                    let view = access.read(&queue);
                    let message = match (&written, &view) {
                        (Err(e), _) => {
                            (format!("Saving the settings of {queue} failed: {e}"), false)
                        }
                        (Ok(()), Err(e)) => (
                            format!("Saved, but reading {queue} back failed: {e}"),
                            false,
                        ),
                        (Ok(()), Ok(v)) => {
                            let missing = not_taken_in(v, &edits, every_user);
                            if missing.is_empty() {
                                let whom = if every_user {
                                    "every user (read back from the queue's default)"
                                } else {
                                    "you (read back from your own settings)"
                                };
                                (format!("Saved the settings of {queue} for {whom}"), true)
                            } else {
                                (
                                    format!(
                                        "Some settings of {queue} did not take: {}",
                                        missing.join("; ")
                                    ),
                                    false,
                                )
                            }
                        }
                    };
                    JobOutput::Queue(QueueOutcome {
                        generation,
                        port,
                        queue: None,
                        others: Vec::new(),
                        queues: None,
                        saved: Some(queue),
                        view: Some(view),
                        message: Some(message),
                        written: if written.is_ok() { edits } else { Vec::new() },
                    })
                });
        if let Err(e) = result {
            self.toast(e, false);
        }
    }

    pub(super) fn finish_queue_job(&mut self, outcome: QueueOutcome) {
        let selected = self
            .app
            .selected_printer()
            .is_some_and(|p| p.port_name == outcome.port);
        if outcome.generation < self.queues_generation {
            // A Refresh has listed the queues since this job did, so its
            // list is the older one.
            let now = match (&self.windows_queues, self.app.selected_printer()) {
                (Ok(queues), Some(printer)) if selected => {
                    Some(queue_of_printer(queues, printer).0)
                }
                _ => None,
            };
            if let (Some(read), Some(now)) = (&outcome.queue, now) {
                if read.as_ref().ok() != Some(&now) {
                    // Read again when it is shown.
                    self.queue_panel.queue = None;
                    self.queue_panel.view = None;
                    return;
                }
            }
        } else if let Some(queues) = outcome.queues {
            self.windows_queues = Ok(queues);
        }
        let same_queue = matches!(
            (&outcome.saved, &self.queue_panel.queue),
            (Some(saved), Some(Ok(Some(shown)))) if saved == shown
        );
        let disconnected = self
            .missing
            .as_ref()
            .is_some_and(|owner| owner.port == outcome.port);
        if same_queue && (selected || disconnected) {
            self.queue_panel
                .edits
                .retain(|edit| !outcome.written.contains(edit));
        }
        if !selected || (outcome.saved.is_some() && !same_queue) {
            if disconnected && same_queue {
                if let Some(view) = outcome.view {
                    self.queue_panel.view = Some(view);
                }
            }
            if let Some((message, ok)) = outcome.message {
                if ok {
                    self.report_success(message);
                } else {
                    self.report_error(message);
                }
            }
            return;
        }
        if let Some(queue) = outcome.queue {
            if !matches!(queue, Ok(Some(_))) {
                self.queue_panel.view = None;
            }
            self.queue_panel.queue = Some(queue);
            self.queue_panel.others = outcome.others;
        }
        if let Some(view) = outcome.view {
            self.queue_panel.view = Some(view);
            self.queue_panel.drop_settled_edits();
        }
        if let Some((message, ok)) = outcome.message {
            // Shown once, in the status line under the tab's buttons (it
            // stays until the next save), and kept in the Activity log. No
            // toast or banner repeats it.
            self.app.log.push(if ok {
                LogEntry::success(message.clone())
            } else {
                LogEntry::error(message.clone())
            });
            self.queue_panel.status = Some((message, ok));
        }
    }

    fn open_queue_properties(&mut self, queue: &str) {
        #[cfg(windows)]
        let result = open_printer_properties(queue);
        #[cfg(not(windows))]
        let result: Result<(), String> = Err(format!(
            "the printer properties of {queue} exist only on Windows"
        ));
        if let Err(e) = result {
            self.report_error(e);
        }
    }

    /// The selected printer's queue's own settings: the 9 print ticket
    /// settings and the 2 printer properties.
    /// The Windows queue settings tab above its button bar. Returns the
    /// scope shown and the queue when the bar applies.
    pub(super) fn queue_panel_body(&mut self, ui: &mut egui::Ui) -> Option<(bool, String)> {
        let busy = self.jobs.is_running(&JobKey::Queue);
        if self.queue_panel.queue.is_none() && !busy && !self.measuring {
            self.queue_refresh();
        }
        ui.label(
            RichText::new(
                "Windows keeps these settings with the print queue and uses them for every job. \
                 They are not part of the saved settings. This tab always shows the queue of the \
                 printer selected in the list of printers.",
            )
            .small()
            .weak(),
        );
        // The selection on the left determines the printer, so this tab
        // needs no separate queue selector.
        let Some(printer) = self.app.selected_printer().cloned() else {
            let edits = !self.queue_panel.edits.is_empty();
            match &self.missing {
                Some(EditOwner { name, .. }) if edits => {
                    ui.label(format!(
                        "You changed the Windows queue settings of {name}, which is not connected. \
                         Connect it and press Refresh to save them."
                    ));
                }
                _ => {
                    ui.label(
                        "No printer is selected. Select a printer in the list of printers to see \
                         the settings of its Windows print queue.",
                    );
                }
            }
            if edits {
                self.discard_queue_edits_button(ui, busy);
            }
            return None;
        };
        let printer_name = self.printer_name(&printer);
        let queue = match &self.queue_panel.queue {
            None => {
                ui.spinner();
                return None;
            }
            Some(Err(e)) => {
                error_ui(ui, &format!("Cannot read the Windows print queues: {e}"));
                if self.queue_access.is_some() {
                    self.queue_retry_ui(ui, busy);
                }
                return None;
            }
            Some(Ok(None)) => {
                ui.label(format!(
                    "The selected printer ({printer_name}) has no Windows print queue, so it has \
                     no Windows queue settings. Add a queue for it on the page Windows printers."
                ));
                self.queue_retry_ui(ui, busy);
                return None;
            }
            Some(Ok(Some(name))) => name.clone(),
        };
        let mut reload = false;
        ui.horizontal_wrapped(|ui| {
            ui.label("Queue of the selected printer:");
            ui.label(RichText::new(queue.as_str()).strong());
            reload = reload_button(ui, busy);
            if busy {
                ui.spinner();
            }
        });
        if !self.queue_panel.others.is_empty() {
            ui.label(
                RichText::new(format!(
                    "This printer also has the Windows queue {}. This tab shows {queue}.",
                    self.queue_panel.others.join(", ")
                ))
                .small()
                .weak(),
            );
        }
        if reload {
            self.queue_refresh();
        }
        let view = match &self.queue_panel.view {
            None => return None,
            Some(Err(e)) => {
                error_ui(ui, &format!("Cannot read the settings: {e}"));
                if !self.queue_panel.edits.is_empty() {
                    self.discard_queue_edits_button(ui, busy);
                }
                self.queue_status_ui(ui);
                return None;
            }
            Some(Ok(v)) => v.clone(),
        };
        if view.queue != queue {
            return None;
        }
        let mut every_user = self.queue_panel.every_user;
        ui.horizontal_wrapped(|ui| {
            ui.label("Show and edit");
            ui.add_enabled_ui(!busy, |ui| {
                ui.radio_value(&mut every_user, false, "Your own settings");
                ui.radio_value(&mut every_user, true, "Default for every user");
            });
        });
        if every_user != self.queue_panel.every_user {
            self.queue_panel.every_user = every_user;
            // The changes are kept, but now against the values of the other
            // scope, which can have some of them already.
            for (id, option) in std::mem::take(&mut self.queue_panel.edits) {
                self.queue_panel
                    .set_edit(id, option, view.current(id, every_user));
            }
        }
        let ticket = match view.ticket_for(every_user) {
            Ok(t) => t.clone(),
            Err(e) => {
                error_ui(
                    ui,
                    &format!("Cannot read the queue's default for every user: {e}"),
                );
                self.queue_status_ui(ui);
                return None;
            }
        };
        let source = match (every_user, ticket.level) {
            (false, 9) => {
                "Document settings: your own settings for this queue (they win over the default)."
            }
            (false, _) => {
                "Document settings: you have none of your own, so these are the queue's default."
            }
            (true, 8) => "Document settings: the queue's default for every user.",
            (true, _) => {
                "Document settings: the queue's default for every user (Windows stores no \
                 separate default, these are the queue's settings)."
            }
        };
        ui.label(RichText::new(source).small().weak());
        if every_user && view.ticket.level == 9 {
            ui.label(
                RichText::new(
                    "You have settings of your own for this queue: your jobs use those, not this \
                     default.",
                )
                .small()
                .weak(),
            );
        }
        setting_table(ui, "queue_ticket", |ui, row| {
            for feature in &ticket.features {
                let current = ticket.selected(feature.id).map(str::to_string);
                let shown = self
                    .queue_panel
                    .edit(feature.id)
                    .map(str::to_string)
                    .or_else(|| current.clone())
                    .unwrap_or_default();
                let mut value = shown.clone();
                let name = setting_name(ui, &feature.label, feature.id);
                row.control(ui, |ui, width| {
                    ui.add_enabled_ui(!busy, |ui| {
                        egui::ComboBox::from_id_salt(("queue_ticket", feature.id))
                            .selected_text(feature.option_label(&value))
                            .width(width)
                            .show_ui(ui, |ui| {
                                for o in &feature.options {
                                    ui.selectable_value(
                                        &mut value,
                                        o.name.clone(),
                                        o.label.as_str(),
                                    );
                                }
                            })
                            .response
                            .labelled_by(name);
                    });
                });
                if value != shown {
                    self.queue_panel
                        .set_edit(feature.id, value, current.as_deref());
                }
            }
        });
        ui.label(
            RichText::new(if every_user {
                "Printer properties: the queue's, for every user (administrator)."
            } else {
                "Printer properties: the queue's, for every user. Choose Default for every user \
                 to change them."
            })
            .small()
            .weak(),
        );
        match &view.props {
            Err(e) => {
                error_ui(
                    ui,
                    &format!("Cannot read the cash drawer and panel buttons: {e}"),
                );
            }
            Ok(props) => {
                setting_table(ui, "queue_props", |ui, row| {
                    for def in rongta_app::printer_props::defs() {
                        let Some(current) = props.value(def.id).map(str::to_string) else {
                            continue;
                        };
                        let shown = self
                            .queue_panel
                            .edit(def.id)
                            .map(str::to_string)
                            .unwrap_or_else(|| current.clone());
                        let mut value = shown.clone();
                        let name = setting_name(ui, def.label, def.id);
                        row.control(ui, |ui, width| {
                            ui.add_enabled_ui(every_user && !busy, |ui| {
                                egui::ComboBox::from_id_salt(("queue_prop", def.id))
                                    .selected_text(rongta_app::printer_props::value_label(&value))
                                    .width(width.min(100.0))
                                    .show_ui(ui, |ui| {
                                        for v in rongta_app::printer_props::VALUES {
                                            ui.selectable_value(
                                                &mut value,
                                                v.to_string(),
                                                rongta_app::printer_props::value_label(v),
                                            );
                                        }
                                    })
                                    .response
                                    .labelled_by(name);
                            });
                        });
                        if value != shown {
                            self.queue_panel
                                .set_edit(def.id, value, Some(current.as_str()));
                        }
                    }
                });
            }
        }
        Some((every_user, view.queue.clone()))
    }

    /// The Windows queue settings tab's button bar, under its settings area.
    pub(super) fn queue_bar_ui(&mut self, ui: &mut egui::Ui, every_user: bool, queue: &str) {
        let busy = self.jobs.is_running(&JobKey::Queue);
        let edited = !self.queue_panel.edits.is_empty();
        let props_edited = self.queue_panel.has_property_edits();
        ui.horizontal_wrapped(|ui| {
            let (label, hint) = if every_user {
                (
                    "Save for every user (administrator)",
                    "The queue's default and its printer properties, through wrongta-tool started \
                     as administrator, then read back from the queue's default",
                )
            } else {
                (
                    "Save for me",
                    "Your own settings for this queue (no administrator rights needed)",
                )
            };
            // Not while a save runs: it would go on all the same.
            self.discard_queue_edits_button(ui, busy);
            if ui.button("Windows printer properties").clicked() {
                self.open_queue_properties(queue);
            }
            if edited {
                ui.label(RichText::new("modified").color(WARNING));
            }
            let enabled = edited && !busy && (every_user || !props_edited);
            if self.save_button(ui, enabled, label, hint) {
                self.queue_save();
            }
        });
        if props_edited && !every_user {
            ui.label(
                RichText::new(
                    "Cash drawer and panel buttons can only be saved for every user. Choose \
                     \"Default for every user\" above to save your changes.",
                )
                .small()
                .weak(),
            );
        }
        self.queue_status_ui(ui);
    }

    fn discard_queue_edits_button(&mut self, ui: &mut egui::Ui, busy: bool) {
        let edited = !self.queue_panel.edits.is_empty();
        if ui
            .add_enabled(edited && !busy, egui::Button::new("Discard changes"))
            .clicked()
        {
            self.queue_panel.edits.clear();
            // Nothing is left to keep for the disconnected printer.
            if self.app.selected_printer().is_none() && !self.has_unsaved_edits() {
                self.missing = None;
                if !self.app.printers.is_empty() {
                    self.select_printer(0);
                }
            }
        }
    }

    /// The buttons of a tab whose queue or settings could not be read. The
    /// changes are kept until the user saves or discards them.
    fn queue_retry_ui(&mut self, ui: &mut egui::Ui, busy: bool) {
        ui.horizontal_wrapped(|ui| {
            if reload_button(ui, busy) {
                self.queue_refresh();
            }
            if !self.queue_panel.edits.is_empty() {
                self.discard_queue_edits_button(ui, busy);
                ui.label(RichText::new("modified").color(WARNING));
            }
            if busy {
                ui.spinner();
            }
        });
        self.queue_status_ui(ui);
    }

    /// The outcome of the last save, until the next one. A failure can hold
    /// a command to run, so it can be copied.
    fn queue_status_ui(&self, ui: &mut egui::Ui) {
        if let Some((message, ok)) = &self.queue_panel.status {
            let color = if *ok { SUCCESS } else { ERROR };
            ui.colored_label(color, message.as_str());
            if !ok && ui.small_button("Copy message").clicked() {
                ui.ctx().copy_text(message.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::dialogs::Confirm;
    use super::super::testing::{
        demo_gui, draw_once, on_usb_ports, queue_gui, queue_read, real_shaped_features, relist,
        rongta_queue, settings, usb001_queue_view,
    };
    use super::super::Tab;
    use super::*;
    use rongta_app::LogKind;
    use rongta_settings::Section;

    #[test]
    fn queue_tool_treats_an_option_as_a_literal_queue_name() {
        let args = queue_tool_args("--all-users", &[("x", "1".into()), ("y", "2".into())]);
        assert_eq!(
            args,
            [
                "queue-settings",
                "--set",
                "x=1",
                "--set",
                "y=2",
                "--all-users",
                "--",
                "--all-users"
            ]
        );
    }

    #[test]
    fn queue_tool_error_shows_the_verified_command() {
        let args = queue_tool_args(
            "a'b & $(x)\u{2019}",
            &[("x", "1".into()), ("y", "2".into())],
        );
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(
            queue_tool_error(5, r"Z:\Test Files\Wrongta\wrongta-tool.exe", &args),
            "The queue settings tool exited with code 5. To see the reason, run this command \
             in PowerShell as administrator.\n\n\
             & 'Z:\\Test Files\\Wrongta\\wrongta-tool.exe' 'queue-settings' '--set' 'x=1' '--set' 'y=2' \
             '--all-users' '--' ('a''b & $(x)' + [char]8217 + '')"
        );
    }

    #[test]
    fn queue_panel_keeps_only_real_changes() {
        let mut panel = QueuePanel::default();
        panel.set_edit("buzzer", "V1".into(), Some("V0"));
        panel.set_edit("drawer_kick", "V1".into(), Some("V0"));
        assert_eq!(panel.edit("buzzer"), Some("V1"));
        assert!(panel.has_property_edits());
        // Back to the queue's own value: no change left.
        panel.set_edit("drawer_kick", "V0".into(), Some("V0"));
        assert_eq!(panel.edit("drawer_kick"), None);
        assert!(!panel.has_property_edits());
        panel.set_edit("buzzer", "V2".into(), Some("V0"));
        assert_eq!(panel.edits, vec![("buzzer", "V2".to_string())]);
    }

    #[test]
    fn a_save_for_every_user_is_checked_against_the_default() {
        let view = usb001_queue_view(Ok(settings("V0", 8)));
        let wanted = vec![("buzzer", "V2".to_string())];
        // This user's own settings have V2, the default does not: a save for
        // every user that did not reach the default is reported.
        assert!(not_taken_in(&view, &wanted, false).is_empty());
        let missing = not_taken_in(&view, &wanted, true);
        assert_eq!(missing.len(), 1);
        assert!(
            missing[0].contains("the default for every user has V0"),
            "{missing:?}"
        );
        // Printer properties are compared in both scopes.
        let props = vec![("drawer_kick", "V1".to_string())];
        assert_eq!(not_taken_in(&view, &props, true).len(), 1);
        assert!(not_taken_in(&view, &[("panel_buttons", "V1".to_string())], true).is_empty());
        // A default that cannot be read is never taken as saved.
        let unread = usb001_queue_view(Err("GetPrinter level 8 failed (error 5)".into()));
        let missing = not_taken_in(&unread, &wanted, true);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("cannot read"), "{missing:?}");
        assert!(unread.ticket_for(true).is_err());
        assert_eq!(
            unread.ticket_for(false).unwrap().selected("buzzer"),
            Some("V2")
        );
    }

    #[test]
    fn edits_follow_the_scope_shown() {
        // In the every-user view the current value is the default's (V0), so
        // choosing Long beep there is an edit even though this user's own
        // settings already have it.
        let view = usb001_queue_view(Ok(settings("V0", 8)));
        let mut panel = QueuePanel::default();
        let current = view.ticket_for(true).unwrap().selected("buzzer");
        panel.set_edit("buzzer", "V2".into(), current);
        assert_eq!(panel.edit("buzzer"), Some("V2"));
        let current = view.ticket_for(false).unwrap().selected("buzzer");
        panel.set_edit("buzzer", "V2".into(), current);
        assert_eq!(panel.edit("buzzer"), None);
    }

    #[test]
    fn demo_mode_reads_no_windows_queue() {
        let mut gui = demo_gui("queue");
        gui.queue_refresh();
        assert!(matches!(gui.queue_panel.queue, Some(Err(_))));
        assert!(gui.jobs.is_idle());
    }

    #[test]
    fn the_queue_settings_have_a_settings_tab_of_their_own() {
        let mut gui = demo_gui("queuetab");
        gui.tab = Tab::Settings;
        assert!(!gui.settings_queue_tab);
        let ctx = egui::Context::default();
        for queue_tab in [true, false] {
            gui.settings_queue_tab = queue_tab;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
            output.textures_delta.clear();
            assert_eq!(gui.settings_queue_tab, queue_tab);
        }
        // The section of the saved settings is kept while the queue tab shows.
        gui.settings_section = Section::Paper;
        gui.settings_queue_tab = true;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
        assert_eq!(gui.settings_section, Section::Paper);
    }

    /// The Windows queue settings tab follows the printer selection on the
    /// left and has no separate drop-down.
    #[test]
    fn the_queue_tab_shows_the_queue_of_the_printer_selected_on_the_left() {
        let mut gui = demo_gui("queuefollows");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
            rongta_queue("Second on USB003", "USB003"),
        ];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(queues.clone())),
        );
        // By port, never by name: each printer's own queue, the first of
        // several, and none for a printer without one.
        assert_eq!(
            queue_of_printer(&queues, &gui.app.printers[0]),
            (Some("BackCounter".to_string()), Vec::new())
        );
        assert_eq!(
            queue_of_printer(&queues, &gui.app.printers[1]),
            (
                Some("ReceiptPrinter_2".to_string()),
                vec!["Second on USB003".to_string()]
            )
        );
        assert_eq!(
            queue_of_printer(&queues, &gui.app.printers[2]),
            (None, Vec::new())
        );
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        let ctx = egui::Context::default();
        for index in [0usize, 1, 0] {
            // No unsaved edits: the switch happens at once.
            gui.request_select(index);
            assert_eq!(gui.app.selected, Some(index));
            assert!(gui.confirm.is_none());
            assert!(
                gui.queue_panel.queue.is_none(),
                "a new selection reads its own queue"
            );
            let printer = gui.app.printers[index].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            let own = queue_of_printer(&queues, &printer).0;
            assert_eq!(gui.queue_panel.queue, Some(Ok(own.clone())));
            let shown = match &gui.queue_panel.view {
                Some(Ok(view)) => Some(view.queue.clone()),
                _ => None,
            };
            assert_eq!(shown, own);
            draw_once(&mut gui, &ctx, egui::RawInput::default());
            assert_eq!(gui.app.selected, Some(index));
        }
        // A read that finishes for a printer no longer selected is not shown.
        let other = gui.app.printers[1].clone();
        gui.finish_queue_job(queue_read(&other, &queues));
        assert_eq!(
            gui.queue_panel.queue,
            Some(Ok(Some("BackCounter".to_string())))
        );
        // The same for a save's read-back of another queue: only its message.
        let mut saved = queue_read(&other, &queues);
        saved.port = gui.app.printers[0].port_name.clone();
        saved.queue = None;
        saved.saved = Some("ReceiptPrinter_2".into());
        saved.message = Some(("Saved the settings of ReceiptPrinter_2".into(), true));
        gui.finish_queue_job(saved);
        let shown = match &gui.queue_panel.view {
            Some(Ok(view)) => Some(view.queue.clone()),
            _ => None,
        };
        assert_eq!(shown.as_deref(), Some("BackCounter"));
        assert!(gui.queue_panel.status.is_none());
        // A queue renamed in Windows: Refresh makes the tab read it again.
        let renamed = vec![rongta_queue("Front counter", "USB001")];
        let listed = gui.app.printers.clone();
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(listed), Ok(renamed)));
        assert!(gui.queue_panel.queue.is_none());
        // No queue picker exists in the program (it was a ComboBox with
        // this id).
        assert!(!include_str!("queue_panel.rs").contains(concat!("\"queue", "_pick\"")));
    }

    #[test]
    fn a_printer_without_a_windows_queue_says_so_in_the_queue_tab() {
        let mut gui = demo_gui("noqueue");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(queues.clone())),
        );
        gui.select_printer(2);
        let printer = gui.app.printers[2].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert!(gui.queue_panel.view.is_none());
        let ctx = egui::Context::default();
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        gui.tab = Tab::Dashboard;
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        // Still no queue, and the printer stays selected.
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert_eq!(gui.app.selected, Some(2));
    }

    #[test]
    fn queue_jobs_preserve_edits_made_after_they_started() {
        let mut gui = demo_gui("queuejobs");
        let printer = on_usb_ports(&mut gui).remove(0);
        let queues = [rongta_queue("Q", "USB001")];
        let read = queue_read(&printer, &queues);
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.finish_queue_job(read);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));

        gui.queue_panel
            .set_edit("drawer_kick", "V1".into(), Some("V0"));
        let mut save = queue_read(&printer, &queues);
        save.queue = None;
        save.saved = Some(queues[0].name.clone());
        save.written = gui.queue_panel.edits.clone();
        gui.queue_panel.set_edit("buzzer", "V0".into(), Some("V2"));
        gui.queue_panel
            .set_edit("panel_buttons", "V0".into(), Some("V1"));
        gui.finish_queue_job(save);
        assert_eq!(gui.queue_panel.edit("drawer_kick"), None);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V0"));
        assert_eq!(gui.queue_panel.edit("panel_buttons"), Some("V0"));
    }

    #[test]
    fn a_save_completed_during_disconnection_clears_only_matching_edits() {
        let mut gui = demo_gui("disconnected_save");
        let printers = on_usb_ports(&mut gui);
        let queues = [rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.queue_panel
            .set_edit("drawer_kick", "V1".into(), Some("V0"));
        let mut save = queue_read(&printers[0], &queues);
        save.queue = None;
        save.queues = None;
        save.saved = Some(queues[0].name.clone());
        let saved_view = save.view.as_mut().unwrap().as_mut().unwrap();
        saved_view.default = Ok(settings("V1", 8));
        saved_view.props.as_mut().unwrap().values[0] = ("drawer_kick", "V1".into());
        save.written = gui.queue_panel.edits.clone();
        gui.queue_panel.set_edit("buzzer", "V0".into(), Some("V2"));
        gui.queue_panel
            .set_edit("panel_buttons", "V1".into(), Some("V0"));
        gui.printers_read("Refresh", Vec::new());
        assert_eq!(gui.missing.as_ref().map(|o| &o.port), Some(&save.port));
        gui.finish_queue_job(save);
        gui.printers_read("Refresh", printers);
        assert_eq!(gui.app.selected, Some(0));
        let view = gui.queue_panel.view.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(
            view.ticket_for(true).unwrap().selected("buzzer"),
            Some("V1")
        );
        assert_eq!(
            view.props.as_ref().unwrap().value("drawer_kick"),
            Some("V1")
        );
        assert_eq!(gui.queue_panel.edit("drawer_kick"), None);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V0"));
        assert_eq!(gui.queue_panel.edit("panel_buttons"), Some("V1"));
    }

    #[test]
    fn first_refresh_keeps_queue_edits_when_only_another_printer_remains() {
        let mut gui = demo_gui("single_remaining");
        let printers = on_usb_ports(&mut gui);
        gui.printers_read("Refresh", printers.clone());
        assert_eq!(gui.app.selected, Some(0));
        assert!(!gui.app.has_unsaved_changes());
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.printers_read("Refresh", vec![printers[1].clone()]);
        assert_eq!(gui.app.selected, None);
        assert!(!gui.app.has_unsaved_changes());
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
    }

    #[test]
    fn queue_refresh_clears_stale_data_without_a_selection() {
        let mut gui = demo_gui("no_selection");
        gui.app.selected = None;
        gui.queue_panel.view = Some(Err(String::new()));
        gui.queue_panel.others.push(String::new());
        gui.queue_refresh();
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert!(gui.queue_panel.view.is_none());
        assert!(gui.queue_panel.others.is_empty());
    }

    #[test]
    fn queue_edits_follow_a_disconnected_printer_across_refreshes() {
        let mut gui = demo_gui("reconnect");
        let printers = on_usb_ports(&mut gui);
        let queues = [rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        for remaining in [
            printers[1..].to_vec(),
            vec![printers[1].clone()],
            Vec::new(),
        ] {
            gui.printers_read("Refresh", remaining);
            assert_eq!(gui.app.selected, None);
            gui.queue_refresh();
            gui.queue_save();
            assert!(gui.jobs.is_idle());
            assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
            if !gui.app.printers.is_empty() {
                gui.request_select(0);
                assert!(matches!(
                    gui.confirm.take(),
                    Some(Confirm::SwitchPrinter(..))
                ));
                assert_eq!(gui.app.selected, None);
            }
        }
        gui.printers_read("Refresh", vec![printers[1].clone(), printers[0].clone()]);
        assert_eq!(gui.app.selected, Some(1));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
        assert!(matches!(gui.queue_panel.view, Some(Ok(_))));
    }

    #[test]
    fn switching_printers_with_unsaved_queue_edits_asks_first() {
        let mut gui = demo_gui("queueedits");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(queues.clone())),
        );
        gui.select_printer(0);
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        gui.queue_panel.set_edit("buzzer", "V2".into(), Some("V0"));
        assert!(!gui.app.has_unsaved_changes());
        gui.request_select(1);
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V2"));
        assert_eq!(
            gui.confirm,
            Some(Confirm::SwitchPrinter(
                gui.app.printers[1].port_name.clone(),
                gui.printer_name(&gui.app.printers[1])
            ))
        );
        // The question shows (it offers no "Save, then switch" for queue
        // edits) and nothing changes until it is answered.
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        assert!(gui.confirm.is_some());
        assert_eq!(gui.app.selected, Some(0));
        // A Refresh keeps the edits and the queue shown.
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V2"));
        assert_eq!(
            gui.queue_panel.queue,
            Some(Ok(Some("BackCounter".to_string())))
        );
        // Discard changes: the switch reads the new printer's own queue.
        gui.confirm = None;
        gui.select_printer(1);
        assert!(gui.queue_panel.edits.is_empty());
        assert!(gui.queue_panel.queue.is_none());
    }

    /// Two printers with a queue each, the first one selected.
    const TWO: &[(&str, &str)] = &[("BackCounter", "USB001"), ("Kitchen", "USB003")];

    #[test]
    fn a_save_goes_only_to_the_queue_that_still_prints_to_this_printer() {
        let (mut gui, windows) = queue_gui("moved_queue", TWO);
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        // Somebody swaps the ports of the two queues in Windows. The panel
        // still shows the old name.
        for (queue, port) in windows
            .queues
            .lock()
            .unwrap()
            .iter_mut()
            .zip(["USB003", "USB001"])
        {
            queue.ports = port.into();
        }
        gui.queue_save();
        gui.poll_jobs();
        assert!(windows.written.lock().unwrap().is_empty());
        let (message, ok) = gui.queue_panel.status.clone().unwrap();
        assert!(
            !ok && message.contains("no longer prints to this printer"),
            "{message}"
        );
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
        // Reload shows the queue it has now, with the change still there.
        gui.queue_refresh();
        gui.poll_jobs();
        assert_eq!(gui.queue_panel.queue, Some(Ok(Some("Kitchen".into()))));
        gui.queue_save();
        gui.poll_jobs();
        assert_eq!(
            *windows.written.lock().unwrap(),
            [("Kitchen".to_string(), false, "buzzer", "V1".to_string())]
        );
        assert!(gui.queue_panel.edits.is_empty());
        // Nothing is written either while Windows cannot list the queues.
        gui.queue_panel.set_edit("buzzer", "V0".into(), Some("V1"));
        *windows.list_error.lock().unwrap() = Some("the spooler is stopped".into());
        gui.queue_save();
        gui.poll_jobs();
        assert_eq!(windows.written.lock().unwrap().len(), 1);
        assert!(gui
            .queue_panel
            .status
            .as_ref()
            .unwrap()
            .0
            .contains("the spooler is stopped"));
    }

    #[test]
    fn a_refresh_reads_the_queue_settings_again() {
        let (mut gui, windows) = queue_gui("reread", TWO);
        let printers = gui.app.printers.clone();
        // Another program changes the buzzer.
        windows
            .written
            .lock()
            .unwrap()
            .push(("BackCounter".into(), false, "buzzer", "V0".into()));
        relist(&mut gui, printers.clone());
        let shown = |gui: &RongtaGui| match &gui.queue_panel.view {
            Some(Ok(view)) => view.current("buzzer", false).map(str::to_string),
            _ => None,
        };
        assert_eq!(shown(&gui).as_deref(), Some("V0"));
        // The settings on screen are not replaced below the user's changes.
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V0"));
        let reads = *windows.reads.lock().unwrap();
        relist(&mut gui, printers);
        assert_eq!(*windows.reads.lock().unwrap(), reads);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
    }

    #[test]
    fn a_queue_error_goes_away_with_the_next_refresh() {
        let (mut gui, windows) = queue_gui("queue_error", TWO);
        let printers = gui.app.printers.clone();
        *windows.list_error.lock().unwrap() = Some("the spooler is stopped".into());
        gui.queue_refresh();
        gui.poll_jobs();
        assert!(matches!(&gui.queue_panel.queue, Some(Err(e)) if e.contains("stopped")));
        // While it lasts the page does not start the read in every frame.
        relist(&mut gui, printers.clone());
        assert!(matches!(&gui.queue_panel.queue, Some(Err(_))));
        assert_eq!(gui.known_queues_of(&printers[0]), None);
        *windows.list_error.lock().unwrap() = None;
        relist(&mut gui, printers.clone());
        assert!(gui.queue_panel.queue.is_none(), "read again when shown");
        // The same for a queue whose settings could not be read.
        *windows.read_error.lock().unwrap() = Some("access denied".into());
        gui.queue_refresh();
        gui.poll_jobs();
        assert!(matches!(&gui.queue_panel.view, Some(Err(_))));
        *windows.read_error.lock().unwrap() = None;
        relist(&mut gui, printers);
        gui.queue_refresh();
        gui.poll_jobs();
        assert!(matches!(&gui.queue_panel.view, Some(Ok(_))));
    }

    #[test]
    fn an_older_list_of_the_queues_never_replaces_a_newer_one() {
        let (mut gui, windows) = queue_gui("older_list", TWO);
        let printers = gui.app.printers.clone();
        let mut old = queue_read(&printers[0], &windows.queues.lock().unwrap());
        old.generation = gui.queues_generation;
        // The queue is renamed and a Refresh sees it before the slow read ends.
        windows.queues.lock().unwrap()[0].name = "Front".into();
        relist(&mut gui, printers.clone());
        gui.finish_queue_job(old);
        assert_eq!(gui.queues_of(&printers[0]), ["Front"]);
        assert!(gui.queue_panel.queue.is_none(), "read again when shown");
    }

    #[test]
    fn a_queue_job_that_stops_unexpectedly_is_not_started_again_every_frame() {
        let (mut gui, _) = queue_gui("queue_panic", TWO);
        gui.queue_panel = QueuePanel::default();
        gui.job_failed(
            &JobKey::Queue,
            "Reading the queue settings failed: panic".into(),
        );
        assert!(matches!(&gui.queue_panel.queue, Some(Err(e)) if e.contains("panic")));
        assert!(gui.app.last_error.is_some());
    }

    #[test]
    fn the_window_waits_for_a_queue_save() {
        let (mut gui, _) = queue_gui("save_close", TWO);
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.queue_save();
        assert!(gui.jobs.blocks_closing().is_some());
        gui.poll_jobs();
        assert!(gui.jobs.blocks_closing().is_none());
        gui.queue_refresh();
        assert!(gui.jobs.blocks_closing().is_none(), "a read can be stopped");
        gui.poll_jobs();
    }

    /// The fixture reproduces the settings shown for a real Windows queue
    /// so the test covers those settings on the queue tab.
    #[test]
    fn the_queue_test_ticket_is_real_shaped() {
        let features = real_shaped_features();
        assert!(features.len() >= 9, "{}", features.len());
        assert!(features.iter().any(|f| f.id == "buzzer"), "{features:?}");
        assert!(features.iter().any(|f| f.id == "cut_mode"), "{features:?}");
    }

    /// Windows queue settings saves report their outcome once in the status
    /// line. Settings saves and device operations also report each outcome
    /// in one place, including failures.
    #[test]
    fn each_outcome_is_shown_in_one_place_only() {
        let mut gui = demo_gui("once");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(queues.clone())),
        );
        gui.select_printer(0);
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        for (text, ok) in [
            ("Saved the settings of BackCounter for every user (read back from the queue's default)", true),
            ("Saving the settings of BackCounter failed: access denied", false),
        ] {
            gui.toast = None;
            gui.app.last_error = None;
            let logged = gui.app.log.len();
            let mut saved = queue_read(&printer, &queues);
            saved.saved = Some("BackCounter".into());
            saved.message = Some((text.to_string(), ok));
            gui.finish_queue_job(saved);
            assert_eq!(gui.queue_panel.status, Some((text.to_string(), ok)));
            assert!(gui.toast.is_none(), "no toast repeats the status line: {text}");
            assert!(gui.app.last_error.is_none(), "no banner repeats the status line: {text}");
            assert_eq!(gui.app.log.len(), logged + 1);
            assert_eq!(gui.app.log.last().map(|e| e.message.as_str()), Some(text));
            assert_eq!(gui.app.log.last().map(|e| e.kind == LogKind::Error), Some(!ok));
        }
        // A save whose queue is no longer the one shown: the status line is
        // not there, so the outcome goes to one other place.
        gui.queue_panel.status = None;
        gui.toast = None;
        let mut elsewhere = queue_read(&printer, &queues);
        elsewhere.port = "USB999".into();
        elsewhere.saved = Some("BackCounter".into());
        elsewhere.message = Some(("Saved the settings of BackCounter".into(), true));
        gui.finish_queue_job(elsewhere);
        assert!(gui.queue_panel.status.is_none());
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        assert!(gui.app.last_error.is_none());
        // A device operation that fails: banner only.
        gui.toast = None;
        gui.app.last_error = None;
        gui.report_error("Send now failed: timeout");
        assert!(gui.app.last_error.is_some());
        assert!(gui.toast.is_none());
        // A success: toast only.
        gui.report_success("The printer received the profile's mode settings.");
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        assert_eq!(
            gui.app.last_error.as_deref(),
            Some("Send now failed: timeout")
        );
    }
}
