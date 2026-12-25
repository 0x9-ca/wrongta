//! The printer list, the names of the printers and the selection.

use eframe::egui;
use egui::RichText;

use rongta_app::LogEntry;
use rongta_usb::UsbPrinter;

use super::dialogs::Confirm;
use super::jobs::{EnumeratedBackend, JobKey};
use super::queue_panel::{own_queue_names, queue_of_printer, QueuePanel};
use super::style::WARNING;
use super::RongtaGui;

/// The width the line between "Printers" and its count takes (the line sits in
/// its middle, so about 6 points plus the item spacing on each side).
pub(super) const HEADING_LINE_SPACE: f32 = 12.0;

/// The printer to select after the printer list was read: the one selected
/// already, else the first one, so the list always marks the printer whose
/// settings are shown. Unsaved edits of a printer that went away are kept
/// (nothing is selected then, and the Settings tab says so) instead of
/// being laid over another printer. `wrongta-tool` keeps its own rule
/// ([`rongta_app::App::refresh`]): with several printers it picks none.
fn printer_to_show(count: usize, selected: Option<usize>, unsaved: bool) -> Option<usize> {
    match selected {
        Some(index) if index < count => Some(index),
        _ if count > 0 && !unsaved => Some(0),
        _ => None,
    }
}

/// The printer that unsaved changes belong to while it is not connected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EditOwner {
    pub(super) port: String,
    /// As the printer list named it.
    pub(super) name: String,
}

/// List entry for a printer: the names of its Windows print queues as
/// Windows has them now (`queues`, found by port; `None` when they could not
/// be read, so the printer may well have one), the Windows USB port and
/// the serial number behind it, then the model. Printers that share a serial
/// number with another device are flagged.
/// The name, port, serial and model use the normal text colour. A duplicate
/// serial number adds one short amber warning line.
pub(super) fn printer_label(
    style: &egui::Style,
    printer: &UsbPrinter,
    queues: Option<&[String]>,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(
            &mut job,
            style,
            egui::FontSelection::Default,
            egui::Align::Center,
        )
    };
    add(RichText::new(label_text(printer, queues)));
    if printer.serial_conflict {
        add(RichText::new(format!("\n{SERIAL_CONFLICT_LINE}")).color(WARNING));
    }
    if printer.id_query_failed {
        add(RichText::new(format!("\n{ID_QUERY_FAILED_LINE}")).color(WARNING));
    }
    job
}

/// The warning line of a printer whose serial number another printer
/// reports too.
const SERIAL_CONFLICT_LINE: &str = "duplicate serial number";

/// The warning line of a printer that did not say what it is.
const ID_QUERY_FAILED_LINE: &str = "did not answer the ID request";

fn label_text(printer: &UsbPrinter, queues: Option<&[String]>) -> String {
    let name = match queues {
        None => "Windows queues unknown".to_string(),
        Some([]) => "No Windows print queue".to_string(),
        Some(names) => names.join(", "),
    };
    format!(
        "{name}\n{}  serial {}\n{} {:04X}:{:04X}",
        printer.usb_port.as_deref().unwrap_or("no USB port"),
        printer.serial.as_deref().unwrap_or("none"),
        printer.model.as_deref().unwrap_or("Unknown"),
        printer.vid,
        printer.pid,
    )
}

/// One line of the Windows ports panel: the USB port and the queues on it
/// (`None`: they could not be read).
pub(super) fn port_line(printer: &UsbPrinter, queues: Option<&[String]>) -> String {
    let port = printer.usb_port.as_deref().unwrap_or("no USB port");
    match queues {
        None => format!("{port}  (queues not read)"),
        Some([]) => format!("{port}  (no queue)"),
        Some(names) => format!("{port}  {}", names.join(", ")),
    }
}

impl RongtaGui {
    /// Take a fresh printer list.
    pub(super) fn printers_read(&mut self, label: &str, printers: Vec<UsbPrinter>) {
        let armed_printer = self
            .pending_group
            .and_then(|_| self.app.selected_printer().cloned());
        let profile_edits = self.app.has_unsaved_changes();
        let unsaved = self.has_unsaved_edits();
        let before = self.app.selected_printer().map(|p| EditOwner {
            port: p.port_name.clone(),
            name: self.printer_name(p),
        });
        let shown = self.app.settings.clone();
        // App::refresh keeps the settings of a printer that went away, and
        // selects it again when it returns, only while there are unsaved
        // changes. Half-typed text and queue changes count as well here.
        self.app.dirty = unsaved;
        let result = self.app.refresh(&mut EnumeratedBackend(printers));
        self.app.dirty = profile_edits;
        if let Err(e) = result {
            self.report_error(format!("{label} failed: {e}"));
        }
        let gone = before
            .as_ref()
            .filter(|_| self.app.selected.is_none())
            .cloned();
        if gone.is_some() && unsaved {
            // Its changes stay in memory until it returns.
            self.missing = gone.clone();
        }
        if self.app.selected.is_none() {
            let returning = self.missing.as_ref().and_then(|owner| {
                self.app
                    .printers
                    .iter()
                    .position(|p| p.port_name == owner.port)
            });
            let count = self.app.printers.len();
            if let Some(index) = printer_to_show(count, returning, unsaved) {
                if unsaved {
                    // The returning printer's changed settings are still in memory.
                    self.app.selected = Some(index);
                } else {
                    self.app.select(index);
                }
            }
        }
        let mut renamed = false;
        if let (Some(before), Some(now)) = (&before, self.app.selected_printer()) {
            if gone.is_none() && now.port_name != before.port {
                // The same printer under another name (its serial number is
                // no longer unique, or is again): what belongs to it moves
                // along.
                renamed = true;
                let port = now.port_name.clone();
                if let Some(draft) = self.logo_drafts.remove(&before.port) {
                    if draft.has_own_content() {
                        self.logo_drafts.insert(port.clone(), draft);
                    }
                }
                if unsaved {
                    // The settings shown stay with the printer.
                    self.loaded_port = Some(port);
                }
                // Otherwise those of the new name were loaded, and
                // selection_changed() treats them as another printer's.
            }
        }
        if armed_printer.is_some_and(|printer| !self.is_selected(&printer)) {
            self.pending_group = None;
        }
        self.selection_changed();
        let message = match (gone, self.app.selected_printer()) {
            // Buttons that print now mean another printer.
            (Some(gone), Some(now)) => Some(format!(
                "{} is no longer connected. {} is selected now.",
                gone.name,
                self.printer_name(now)
            )),
            // Buttons that send settings now send others.
            (None, Some(now)) if renamed && self.app.settings != shown => Some(format!(
                "Wrongta identifies {} by another name now, so other settings are shown for it. \
                 Check them on the page Settings.",
                self.printer_name(now)
            )),
            _ => None,
        };
        if let Some(message) = message {
            self.app.log.push(LogEntry::info(message.clone()));
            self.toast(message, false);
        }
        self.drop_stale_queue_data();
        self.drop_read_only_logo_drafts();
        if let Some(name) = self.start_port.take() {
            self.select_named(&name);
        }
    }

    /// Select the printer that `--port` names: by its port, by its Windows
    /// port or by the name of its Windows printer.
    fn select_named(&mut self, name: &str) {
        let name = name.trim();
        let is = |other: &str| other.eq_ignore_ascii_case(name);
        let printers = &self.app.printers;
        let by_port = printers.iter().position(|p| is(&p.port_name));
        let index = by_port.or_else(|| {
            let mut others = printers.iter().enumerate().filter(|(_, p)| {
                p.usb_port.as_deref().is_some_and(is)
                    || p.is_legacy_port_name(name)
                    || self.queues_of(p).iter().any(|queue| is(queue))
            });
            // Never a guess between two printers.
            let first = others.next();
            first.filter(|_| others.next().is_none()).map(|(i, _)| i)
        });
        match index {
            Some(index) => self.request_select(index),
            None => self.report_error(format!(
                "The program was started for the printer \"{name}\", but no connected printer \
                 has that name. Check that it is switched on and connected, press Refresh and \
                 select it in the list."
            )),
        }
    }

    /// Bring the Windows queue settings tab and the Dashboard up to date with
    /// the queues that were just listed.
    fn drop_stale_queue_data(&mut self) {
        let Ok(queues) = &self.windows_queues else {
            return;
        };
        // The Windows queue settings tab shows the selected printer's queue
        // as Windows lists it now: read it again when that changed (a queue
        // renamed, added or removed). Unsaved edits stay with the queue they
        // were made for until the user has seen the change.
        let now = self
            .app
            .selected_printer()
            .and_then(|p| queue_of_printer(queues, p).0);
        let edited = !self.queue_panel.edits.is_empty();
        let selected = self.app.selected_printer().is_some();
        match &self.queue_panel.queue {
            Some(Ok(shown)) if *shown != now && !edited => {
                self.queue_panel = QueuePanel::default();
            }
            Some(Ok(Some(shown))) if Some(shown) != now.as_ref() && selected => {
                self.queue_panel.status = Some((
                    format!(
                        "The Windows queue {shown} no longer prints to this printer. Press \
                         Reload to see the queue it has now. Your changes are kept."
                    ),
                    false,
                ));
            }
            // The queues can be listed again, so an earlier failure is out of
            // date. The pages read the settings again when they show them.
            Some(Err(_)) if self.queue_access.is_some() => {
                self.queue_panel.queue = None;
                self.queue_panel.view = None;
            }
            Some(Ok(_)) if matches!(self.queue_panel.view, Some(Err(_))) => {
                self.queue_panel.queue = None;
                self.queue_panel.view = None;
            }
            // The same queue: its settings can have changed in Windows. The
            // values shown stay until the new ones have been read.
            Some(Ok(Some(_)))
                if !edited
                    && self.queue_access.is_some()
                    && !self.jobs.is_running(&JobKey::Queue) =>
            {
                self.queue_refresh();
            }
            _ => {}
        }
    }

    /// The names of the Rongta queues of `printer` at the last refresh.
    pub(super) fn queues_of(&self, printer: &UsbPrinter) -> Vec<String> {
        match &self.windows_queues {
            Ok(queues) => own_queue_names(queues, printer),
            Err(_) => Vec::new(),
        }
    }

    /// [`Self::queues_of`], or `None` when the queues could not be read.
    pub(super) fn known_queues_of(&self, printer: &UsbPrinter) -> Option<Vec<String>> {
        self.windows_queues.is_ok().then(|| self.queues_of(printer))
    }

    /// Changes that would be lost if other settings were loaded now, half
    /// typed text included.
    pub(super) fn has_unsaved_edits(&self) -> bool {
        self.has_unsaved_settings() || !self.queue_panel.edits.is_empty()
    }

    /// Unsaved changes of the saved settings, without the Windows queue's.
    pub(super) fn has_unsaved_settings(&self) -> bool {
        self.app.has_unsaved_changes() || !self.text_edits.is_empty()
    }

    /// How the list names `printer`: its Windows queue names, else its model
    /// and serial number.
    pub(super) fn printer_name(&self, printer: &UsbPrinter) -> String {
        let queues = self.queues_of(printer);
        if queues.is_empty() {
            format!(
                "{} {}",
                printer.model.as_deref().unwrap_or("Rongta"),
                printer.serial.as_deref().unwrap_or(&printer.port_name)
            )
        } else {
            queues.join(", ")
        }
    }

    /// Ask before switching away from unsaved edits.
    pub(super) fn request_select(&mut self, index: usize) {
        if self.app.selected == Some(index) || index >= self.app.printers.len() {
            return;
        }
        // The queue tab follows the selection, so its edits ask as well.
        if self.has_unsaved_edits() {
            let printer = &self.app.printers[index];
            self.confirm = Some(Confirm::SwitchPrinter(
                printer.port_name.clone(),
                self.printer_name(printer),
            ));
        } else {
            self.select_printer(index);
        }
    }

    /// Select a printer, discarding unsaved edits.
    pub(super) fn select_printer(&mut self, index: usize) {
        self.missing = None;
        self.app.select(index);
        self.selection_changed();
    }

    /// Select a printer and keep the settings on screen as unsaved changes of
    /// it. They were changed while no printer was selected.
    pub(super) fn select_with_changes(&mut self, index: usize) {
        self.missing = None;
        self.app.selected = Some(index);
        self.loaded_port = self.app.selected_printer().map(|p| p.port_name.clone());
        self.queue_panel = QueuePanel::default();
        self.status_failed = false;
    }

    /// Reset the per-printer state when a different printer is selected.
    /// The settings come from this program's own saved settings only: the
    /// legacy store HKLM\SOFTWARE\wrongta\Ports is neither read nor written.
    fn selection_changed(&mut self) {
        self.pending_logo = None;
        let port = self.app.selected_printer().map(|p| p.port_name.clone());
        if port == self.loaded_port {
            return;
        }
        self.pending_group = None;
        self.status_failed = false;
        if let Some(Confirm::Import(_) | Confirm::ReplaceExport(_) | Confirm::LoadSettings) =
            self.confirm
        {
            // It was asked about the settings of the printer before.
            self.confirm = None;
        }
        match &self.missing {
            // The printer went away: its changes stay until it returns.
            Some(_) if port.is_none() => {
                if self.queue_panel.edits.is_empty() {
                    self.queue_panel = QueuePanel::default();
                }
                self.loaded_port = None;
                return;
            }
            // It is back, and so are its changes.
            Some(owner) if Some(&owner.port) == port.as_ref() => {
                if self.queue_panel.edits.is_empty() {
                    self.queue_panel = QueuePanel::default();
                }
                self.missing = None;
                self.loaded_port = port;
                return;
            }
            _ => {}
        }
        self.missing = None;
        self.clear_setting_edits();
        self.queue_panel = QueuePanel::default();
        self.loaded_port = port;
        self.settings_loaded();
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::JobOutput;
    use super::super::queue_panel::QueueOutcome;
    use super::super::style::warning_text;
    use super::super::testing::{
        contrast, demo_gui, draw_once, on_usb_ports, queue_gui, relist, rongta_queue, sized,
        without_twin,
    };
    use super::*;
    use egui::Color32;
    use rongta_settings::SettingValue;

    #[test]
    fn demo_printers_are_unique_and_flag_shared_serials() {
        let gui = demo_gui("unique");
        let printers = &gui.app.printers;
        assert_eq!(printers.len(), 3);
        for (i, a) in printers.iter().enumerate() {
            for b in &printers[i + 1..] {
                assert_ne!(a.port_name, b.port_name);
                assert_ne!(a.id, b.id);
            }
        }
        assert!(!printers[0].serial_conflict);
        assert!(printers[1].serial_conflict && printers[2].serial_conflict);
        // With several printers, the GUI selects the first so the list marks
        // the printer whose settings are shown.
        assert_eq!(gui.app.selected, Some(0));
    }

    #[test]
    fn the_window_starts_with_the_printer_it_was_started_for() {
        let queues = [("Front", "USB001"), ("Back counter", "USB003")];
        let (mut gui, _) = queue_gui("start_port", &queues);
        let printers = gui.app.printers.clone();
        let names = [
            printers[1].port_name.clone(),
            printers[1].port_name.to_lowercase(),
            printers[1].legacy_port_name(),
            "usb003".into(),
            "Back counter".into(),
        ];
        for name in names {
            gui.select_printer(0);
            gui.start_port = Some(name.clone());
            relist(&mut gui, printers.clone());
            assert_eq!(gui.app.selected, Some(1), "{name}");
            assert_eq!(gui.app.last_error, None);
        }
        // An unknown name is a message. Nothing is guessed, and it is not
        // looked for again.
        gui.start_port = Some("USB999".into());
        relist(&mut gui, printers);
        assert_eq!(gui.app.selected, Some(1));
        assert!(gui.app.last_error.as_ref().unwrap().contains("\"USB999\""));
        assert_eq!(gui.start_port, None);
    }

    #[test]
    fn the_list_always_marks_the_printer_shown() {
        assert_eq!(printer_to_show(3, None, false), Some(0));
        assert_eq!(printer_to_show(3, Some(2), false), Some(2));
        assert_eq!(printer_to_show(3, Some(2), true), Some(2));
        assert_eq!(printer_to_show(0, None, false), None);
        // A stale index is never kept.
        assert_eq!(printer_to_show(2, Some(5), false), Some(0));
        // Unsaved edits of a printer that went away are not laid over another.
        assert_eq!(printer_to_show(2, None, true), None);

        // On open: settings shown and the first printer marked.
        let mut gui = demo_gui("marked");
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(
            gui.loaded_port.as_deref(),
            Some(gui.app.printers[0].port_name.as_str())
        );
        // Another refresh keeps the printer chosen by hand.
        gui.select_printer(2);
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.app.selected, Some(2));
        assert_eq!(
            gui.loaded_port.as_deref(),
            Some(gui.app.printers[2].port_name.as_str())
        );
        // The chosen printer went away with no edits: the first is marked
        // and its settings are the ones loaded.
        let printers = vec![gui.app.printers[0].clone(), gui.app.printers[1].clone()];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(Vec::new())),
        );
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(
            gui.loaded_port.as_deref(),
            Some(printers[0].port_name.as_str())
        );
        // It went away with unsaved edits: they are kept, nothing is marked,
        // and nothing claims to be a printer's settings.
        gui.select_printer(1);
        gui.app.set_setting("buzzer", SettingValue::Number(1)).ok();
        gui.app.dirty = true;
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(vec![printers[0].clone()]), Ok(Vec::new())),
        );
        assert_eq!(gui.app.selected, None);
        assert!(gui.app.has_unsaved_changes());
        assert_eq!(gui.loaded_port, None);
    }

    #[test]
    fn half_typed_text_survives_a_disconnected_printer() {
        let mut gui = demo_gui("typed_unplug");
        let printers = gui.app.printers.clone();
        gui.select_printer(1);
        gui.text_edits
            .insert("network_ip", ("192.0.".into(), "Invalid address.".into()));
        // The settings themselves are unchanged. Only the text would be lost.
        assert!(!gui.app.has_unsaved_changes());
        gui.printers_read("Refresh", vec![printers[0].clone()]);
        assert_eq!(gui.app.selected, None);
        assert_eq!(gui.text_edits["network_ip"].0, "192.0.");
        let owner = gui.missing.as_ref().unwrap();
        assert_eq!(owner.port, printers[1].port_name);
        // Selecting another printer asks, and names the owner.
        gui.request_select(0);
        assert!(matches!(
            gui.confirm.take(),
            Some(Confirm::SwitchPrinter(..))
        ));
        gui.printers_read("Refresh", printers);
        assert_eq!(gui.app.selected, Some(1));
        assert_eq!(gui.missing, None);
        assert_eq!(gui.text_edits["network_ip"].0, "192.0.");
    }

    #[test]
    fn the_window_says_when_another_printer_is_selected_for_a_missing_one() {
        let mut gui = demo_gui("taken_over");
        let printers = gui.app.printers.clone();
        let gone = gui.printer_name(&printers[0]);
        gui.printers_read("Refresh", vec![printers[1].clone()]);
        assert_eq!(gui.app.selected, Some(0));
        let message = gui.toast.take().expect("a message").message;
        assert!(message.starts_with(&gone), "{message}");
        assert!(
            message.contains(&gui.printer_name(&printers[1])),
            "{message}"
        );
        // Nothing to say when the same printer stays.
        gui.printers_read("Refresh", vec![printers[1].clone()]);
        assert!(gui.toast.is_none());
    }

    /// Its settings are saved under the name it has without the second
    /// printer. Both have the same serial number.
    #[test]
    fn a_printer_that_gets_another_name_shows_the_settings_of_that_name() {
        let mut gui = demo_gui("renamed");
        let both = gui.app.printers.clone();
        let alone = without_twin(&both);
        let density = |gui: &RongtaGui| gui.app.settings.get_u32("density");
        gui.printers_read("Refresh", alone.clone());
        gui.select_printer(1);
        gui.app
            .set_setting("density", SettingValue::Number(3))
            .unwrap();
        assert!(gui.save_settings());
        gui.toast = None;

        // The question is about the settings shown until now.
        gui.confirm = Some(Confirm::ReplaceExport("settings.ini".into()));
        gui.printers_read("Refresh", both.clone());
        assert_eq!(gui.app.selected, Some(2));
        assert_eq!(gui.confirm, None);
        assert_eq!(density(&gui), 8);
        assert_eq!(gui.app.settings.get_u32("paper_width"), 58, "an RP58");
        assert!(!gui.has_unsaved_edits());
        assert!(gui.other_profile.is_some(), "the saved ones are offered");
        let message = gui.toast.take().expect("a message").message;
        assert!(
            message.contains("other settings are shown for it"),
            "{message}"
        );
        // Nothing new happens at the next Refresh, and the offer stays.
        gui.printers_read("Refresh", both.clone());
        assert!(gui.other_profile.is_some() && gui.toast.is_none());

        // The second printer is unplugged.
        gui.printers_read("Refresh", alone);
        assert_eq!(density(&gui), 3);
        assert!(gui.other_profile.is_none());
        assert!(gui.toast.take().is_some());

        // Unsaved changes stay with the printer.
        gui.edit_setting("density", SettingValue::Number(5))
            .unwrap();
        gui.printers_read("Refresh", both);
        assert_eq!(gui.app.selected, Some(2));
        assert_eq!(density(&gui), 5);
        assert!(gui.app.has_unsaved_changes() && gui.toast.is_none());
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn unread_queues_are_not_shown_as_no_queue() {
        let mut gui = demo_gui("unread_queues");
        let printer = gui.app.printers[0].clone();
        gui.windows_queues = Err("the spooler is stopped".into());
        let queues = gui.known_queues_of(&printer);
        assert_eq!(queues, None);
        assert!(!label_text(&printer, queues.as_deref()).contains("No Windows print queue"));
        assert!(port_line(&printer, queues.as_deref()).contains("queues not read"));
        gui.windows_queues = Ok(Vec::new());
        let queues = gui.known_queues_of(&printer);
        assert!(label_text(&printer, queues.as_deref()).starts_with("No Windows print queue"));
    }

    /// Both selected and unselected entries in the Printers list span the
    /// full column width.
    #[test]
    fn the_printer_list_entries_are_the_full_width_of_the_column() {
        let mut gui = demo_gui("listwidth");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        gui.app.selected = Some(0);
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(gui.printer_rows.len(), gui.app.printers.len());
        for (rect, width) in &gui.printer_rows {
            assert!(
                rect.width() >= width - 0.5,
                "entry {rect:?} narrower than the column {width}"
            );
        }
    }

    /// The colour identifies the warning, so the text has no leading "!".
    #[test]
    fn a_warning_has_no_sign_in_front() {
        assert_eq!(warning_text("Warning", "not sent"), "Warning: not sent");
        assert_eq!(warning_text("unknown", ""), "unknown");
        let style = egui::Style::default();
        let mut printer = on_usb_ports(&mut demo_gui("nosign"))[0].clone();
        printer.serial_conflict = true;
        let job = printer_label(&style, &printer, Some(&[]));
        let last = job.text.lines().last().unwrap_or_default().to_string();
        assert_eq!(last, SERIAL_CONFLICT_LINE);
        assert!(!job.text.contains('!'), "{:?}", job.text);
    }

    /// A thin, dim vertical line separates "Printers" from "Total count: N".
    #[test]
    fn the_printers_heading_has_a_dim_line_before_the_count() {
        let mut gui = demo_gui("heading");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(Vec::new())),
        );
        let ctx = egui::Context::default();
        for (w, h) in [(1920.0, 1080.0), (1031.0, 1365.0)] {
            draw_once(&mut gui, &ctx, sized(w, h));
            let [title, line, count] = gui.printers_heading.expect("heading drawn");
            assert!(
                line.min.x >= title.max.x && count.min.x >= line.max.x,
                "{title:?} {line:?} {count:?}"
            );
            assert!(
                line.width() >= HEADING_LINE_SPACE - 0.5,
                "room around the line {line:?}"
            );
            assert!(
                (line.center().y - title.center().y).abs() <= 2.0,
                "line beside the heading"
            );
            let v = ctx.global_style().visuals.clone();
            let dim = v.widgets.noninteractive.bg_stroke.color;
            let bg = v.panel_fill;
            assert!(
                dim != Color32::TRANSPARENT && contrast(dim, bg) > 1.2,
                "line visible"
            );
            assert!(
                contrast(dim, bg) < contrast(v.text_color(), bg),
                "line dimmer than the text"
            );
        }
    }

    #[test]
    fn the_list_names_each_printer_by_its_windows_queue_after_a_rename() {
        let mut gui = demo_gui("rename");
        let printers = on_usb_ports(&mut gui);
        let before = vec![
            rongta_queue("Rongta 80Series2 (ID-gd100000000000001)", "USB001"),
            rongta_queue("Rongta 80Series2 (ID-gd1000000000a0002)", "USB003"),
        ];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(before)),
        );
        assert_eq!(
            gui.printer_name(&gui.app.printers[0]),
            "Rongta 80Series2 (ID-gd100000000000001)"
        );
        let selected = gui.app.selected;
        // Renamed in Windows: Refresh shows the new names, matched by port,
        // and keeps the printer chosen.
        let after = vec![
            rongta_queue("ReceiptPrinter_2", "USB003"),
            rongta_queue("BackCounter", "USB001"),
        ];
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(after)),
        );
        assert_eq!(gui.app.selected, selected);
        let names: Vec<String> = gui
            .app
            .printers
            .iter()
            .map(|p| gui.printer_name(p))
            .collect();
        assert_eq!(names[0], "BackCounter");
        assert_eq!(names[1], "ReceiptPrinter_2");
        assert_eq!(gui.queues_of(&gui.app.printers[2]), Vec::<String>::new());
        let first = &gui.app.printers[0];
        let label = label_text(first, gui.known_queues_of(first).as_deref());
        assert!(label.starts_with("BackCounter\nUSB001  serial "), "{label}");
        assert!(!label.contains("RongtaUSB PORT"), "{label}");
        assert_eq!(
            port_line(first, gui.known_queues_of(first).as_deref()),
            "USB001  BackCounter"
        );
        // The queue tab of the second printer shows its queue by its new name.
        assert_eq!(
            queue_of_printer(gui.windows_queues.as_ref().unwrap(), &gui.app.printers[1])
                .0
                .as_deref(),
            Some("ReceiptPrinter_2")
        );
        // The queue removed in Windows: Refresh drops it from the list.
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(
                Ok(printers),
                Ok(vec![rongta_queue("ReceiptPrinter_2", "USB003")]),
            ),
        );
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        assert!(label_text(&gui.app.printers[0], Some(&[])).starts_with("No Windows print queue\n"));
    }

    #[test]
    fn refresh_reads_the_queues_again_and_a_failed_read_names_none() {
        let mut gui = demo_gui("requeue");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(
                Ok(printers.clone()),
                Ok(vec![rongta_queue("Old", "USB001")]),
            ),
        );
        assert_eq!(gui.queues_of(&gui.app.printers[0]), ["Old"]);
        // A failed queue read does not keep the old names, and the printers
        // are still listed.
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Err("spooler stopped".into())),
        );
        assert_eq!(gui.app.printers.len(), printers.len());
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        assert!(gui
            .app
            .log
            .iter()
            .any(|e| e.message.contains("spooler stopped")));
        // The Refresh job reads both lists (the demo has no queues).
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.windows_queues, Ok(Vec::new()));
        // A list read by the queue panel updates the names too. The demo
        // Refresh above listed printers without a Windows USB port, so list
        // the ones on USB001/USB003 again first (no queues yet).
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(Vec::new())),
        );
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        let port = gui.app.selected_printer().unwrap().port_name.clone();
        gui.finish_queue_job(QueueOutcome {
            generation: gui.queues_generation,
            port,
            queue: None,
            others: Vec::new(),
            queues: Some(vec![rongta_queue("New", "USB001")]),
            saved: None,
            view: None,
            message: None,
            written: Vec::new(),
        });
        assert_eq!(gui.queues_of(&gui.app.printers[0]), ["New"]);
    }

    #[test]
    fn switching_printers_with_unsaved_changes_asks_first() {
        let mut gui = demo_gui("switch");
        gui.select_printer(0);
        gui.app.set_setting("buzzer", SettingValue::Number(1)).ok();
        gui.app.dirty = true;
        let edited = gui.app.settings.clone();
        gui.request_select(1);
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert_eq!(
            gui.confirm,
            Some(Confirm::SwitchPrinter(
                gui.app.printers[1].port_name.clone(),
                gui.printer_name(&gui.app.printers[1])
            ))
        );
        // Refresh keeps the edits and the selection.
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert!(gui.app.has_unsaved_changes());
        // Re-selecting the same printer keeps them too.
        gui.request_select(0);
        assert!(gui.app.has_unsaved_changes());
    }
}
