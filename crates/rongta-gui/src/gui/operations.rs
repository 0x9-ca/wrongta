//! Starting operations on a printer and applying the results of all jobs.

use std::panic::{catch_unwind, AssertUnwindSafe};

use std::time::SystemTime;

use rongta_app::LogEntry;
use rongta_image::stored_logos;
use rongta_usb::{normalize_device_key, UsbPrinter};

use super::jobs::{
    run_device_op, AppliedSettings, DeviceOp, DeviceOutcome, JobKey, JobOutput, Jobs,
    RemovalRefresh, WindowsOutcome,
};
use super::logos::{LogoAction, LogoChange, LogoDraft};
use super::queue_panel::QueuePanel;
use super::RongtaGui;

/// Entries kept in the Activity log. The window can stay open for weeks.
const LOG_LIMIT: usize = 2000;

/// Whether an operation only reads. Every other one must finish before the
/// window closes: a printer that got half an image takes the next receipt
/// for the rest of it.
fn only_reads(op: &DeviceOp) -> bool {
    matches!(op, DeviceOp::QueryStatus | DeviceOp::QueryCounter)
}

impl RongtaGui {
    pub(super) fn job_failed(&mut self, key: &JobKey, error: String) {
        if let JobKey::LogoFiles(port) = key {
            self.pending_logo = None;
            // Remember the failed load so a bad file cannot restart the job every frame.
            self.queued_drops.remove(port);
            self.logo_drafts
                .entry(port.clone())
                .or_insert_with(|| LogoDraft {
                    load_error: Some(error.clone()),
                    ..Default::default()
                });
        } else if let JobKey::Device(_) = key {
            for draft in self.logo_drafts.values_mut() {
                if let Some((job, action)) = &draft.writing {
                    if job == key {
                        draft.uncertain = true;
                        draft.dirty |= *action == LogoAction::Upload;
                        draft.writing = None;
                    }
                }
            }
        }
        match key {
            // Pages start these reads themselves when nothing is known yet.
            // With the failure stored they do not start again in every frame.
            JobKey::Queue => self.queue_read_failed(&error),
            JobKey::Windows if self.monitor_state.is_none() => {
                self.monitor_state = Some(Err(error.clone()));
            }
            JobKey::Enumerate => {
                self.searched = true;
                for entry in &mut self.pages {
                    entry.page.refreshed(Some(&error));
                }
            }
            _ => {}
        }
        self.report_error(error);
    }

    pub(super) fn refresh(&mut self) {
        self.pending_logo = None;
        if self.queue_access.is_some() {
            // Only what Windows recorded is read. Without an answer there is
            // nothing to show, and the list of printers says the rest.
            let _ = self
                .jobs
                .start(JobKey::NotAllowed, "Looking for other printers", || {
                    JobOutput::NotAllowed(rongta_usb::not_allowed_printers().unwrap_or_default())
                });
        }
        let kind = self.backend.clone();
        let queues = self.queue_access.clone();
        if let Err(e) = self.jobs.start(JobKey::Enumerate, "Refresh", move || {
            let printers = kind.make().printers();
            JobOutput::Enumerated(printers, queues.map_or(Ok(Vec::new()), |q| q.list()))
        }) {
            if !self.jobs.is_running(&JobKey::Enumerate) {
                self.searched = true;
            }
            self.toast(e, false);
        }
    }

    /// Find out which account this program runs as, in the background: a
    /// domain account can take Windows a moment.
    pub(super) fn read_account(&mut self) {
        let _ = self.jobs.start(JobKey::Account, "Reading the account", || {
            #[cfg(windows)]
            let elevated = rongta_app::elevate::is_elevated().ok();
            #[cfg(not(windows))]
            let elevated = None;
            JobOutput::Account {
                elevated,
                notice: rongta_app::elevate::run_account()
                    .ok()
                    .and_then(|account| account.notice()),
            }
        });
    }

    /// The first search for printers has not ended yet.
    pub(super) fn searching(&self) -> bool {
        !self.searched
    }

    /// Start `op` on the selected printer.
    pub(super) fn start_device_op(&mut self, label: &str, op: DeviceOp) {
        let _ = self.try_device_op(label, op);
    }

    /// Start `op` on the selected printer. False when it could not start, which
    /// the user has been told then.
    pub(super) fn try_device_op(&mut self, label: &str, op: DeviceOp) -> bool {
        self.pending_logo = None;
        let invalid = match &op {
            DeviceOp::Apply(_) => !self.text_edits.is_empty(),
            DeviceOp::ApplyGroup(_, group) => !self.group_valid(*group),
            _ => false,
        };
        if invalid {
            self.pending_group = None;
            self.report_error("Correct the fields with errors before sending settings.");
            return false;
        }
        let printer = match self.app.require_printer() {
            Ok(p) => p.clone(),
            Err(e) => {
                self.toast(e, false);
                return false;
            }
        };
        let (kind, timeout) = (self.backend.clone(), self.app.timeout);
        let dir = self.app.settings_dir.clone();
        let start = if only_reads(&op) {
            Jobs::start
        } else {
            Jobs::start_must_finish
        };
        let result = start(&mut self.jobs, JobKey::device(&printer), label, move || {
            let mut outcome = run_device_op(kind, printer, timeout, op);
            if let (Ok(()), Some(attempt)) = (&outcome.result, &outcome.logos) {
                let port = &outcome.printer.port_name;
                outcome.storage_error = catch_unwind(AssertUnwindSafe(|| match &attempt.change {
                    LogoChange::Upload(list) => stored_logos::save(&dir, port, list).err(),
                    LogoChange::Clear => stored_logos::remove(&dir, port).err(),
                }))
                .unwrap_or_else(|_| {
                    Some("The local storage operation stopped unexpectedly.".into())
                });
            }
            JobOutput::Device(Box::new(outcome))
        });
        let started = result.map_err(|e| self.toast(e, false));
        started.is_ok()
    }

    /// True when an operation on the selected printer is running.
    pub(super) fn selected_busy(&self) -> bool {
        self.app
            .selected_printer()
            .is_some_and(|p| self.jobs.is_running(&JobKey::device(p)))
    }

    /// True when a device operation can be started now.
    pub(super) fn device_ready(&self) -> bool {
        self.app.selected_printer().is_some() && !self.selected_busy()
    }

    pub(super) fn is_selected(&self, printer: &UsbPrinter) -> bool {
        self.app.selected_printer().is_some_and(|p| {
            p.id == printer.id
                && normalize_device_key(&p.path) == normalize_device_key(&printer.path)
        })
    }

    /// Apply the results of finished jobs.
    pub(super) fn poll_jobs(&mut self) {
        while let Ok(done) = self.jobs.rx.try_recv() {
            self.jobs.finished(&done.key);
            let ok = matches!(&done.output, Ok(JobOutput::Device(o)) if o.result.is_ok());
            self.page_print_ended(&done.key, ok);
            match done.output {
                Ok(output) => self.finish_job(&done.label, output),
                Err(panic) => self.job_failed(&done.key, format!("{} failed: {panic}", done.label)),
            }
            if done.key == JobKey::Enumerate
                && self.removal_refresh == RemovalRefresh::WaitingForEarlierRefresh
            {
                self.removal_refresh = RemovalRefresh::CheckingQueues;
                self.refresh();
            } else if done.key == JobKey::Enumerate && std::mem::take(&mut self.refresh_again) {
                self.refresh();
            }
        }
        let extra = self.app.log.len().saturating_sub(LOG_LIMIT);
        self.app.log.drain(..extra);
    }

    pub(super) fn finish_job(&mut self, label: &str, output: JobOutput) {
        match output {
            JobOutput::Enumerated(printers, queues) => {
                self.searched = true;
                self.queues_generation += 1;
                if let Err(e) = &queues {
                    self.app.log.push(LogEntry::error(format!(
                        "Cannot read the Windows print queues: {e}"
                    )));
                }
                if let (RemovalRefresh::CheckingQueues, Ok(list)) = (&self.removal_refresh, &queues)
                {
                    self.removal_refresh = RemovalRefresh::Idle;
                    let deleted = matches!(
                        &self.queue_panel.queue,
                        Some(Ok(Some(shown))) if !list.iter().any(|q| q.name.eq_ignore_ascii_case(shown))
                    );
                    if deleted {
                        self.queue_panel = QueuePanel::default();
                    }
                }
                self.windows_queues = queues;
                for entry in &mut self.pages {
                    entry
                        .page
                        .refreshed(printers.as_ref().err().map(String::as_str));
                }
                match printers {
                    Ok(printers) => self.printers_read(label, printers),
                    Err(e) => self.report_error(format!("{label} failed: {e}")),
                }
            }
            JobOutput::LogoFiles(port, draft, errors) => {
                self.pending_logo = None;
                self.logo_drafts.insert(port.clone(), draft);
                if let Some((paths, width)) = self.queued_drops.remove(&port) {
                    self.start_logo_read(port, paths, width);
                }
                let mut errors = errors.into_iter();
                if let Some(first) = errors.next() {
                    if errors.len() == 0 {
                        self.report_error(first);
                    } else {
                        let count = errors.len() + 1;
                        self.report_error(format!(
                            "Wrongta could not add {count} files. {first} See the activity log for the remaining errors."
                        ));
                        self.app.log.extend(errors.map(LogEntry::error));
                    }
                }
            }
            JobOutput::Account { elevated, notice } => {
                self.elevated = elevated;
                if let Some(notice) = notice {
                    self.add_notice(notice);
                }
            }
            JobOutput::NotAllowed(printers) => self.not_allowed = printers,
            JobOutput::Device(outcome) => self.finish_device_op(label, *outcome),
            JobOutput::Windows(outcome) => self.finish_windows_task(outcome),
            JobOutput::Queue(outcome) => self.finish_queue_job(outcome),
        }
    }

    fn finish_device_op(&mut self, label: &str, outcome: DeviceOutcome) {
        let name = self.printer_name(&outcome.printer);
        // With several printers the bytes alone do not say where they went.
        let several = self.app.printers.len() > 1;
        self.app
            .log
            .extend(outcome.log.into_iter().map(|mut entry| {
                if several {
                    entry.message = format!("{name}: {}", entry.message);
                }
                entry
            }));
        if let Some(attempt) = outcome.logos {
            self.finish_logos(outcome.printer, attempt, outcome.storage_error);
            return;
        }
        let current = self.is_selected(&outcome.printer);
        if outcome.status_query {
            for entry in &mut self.pages {
                entry.page.status_read(
                    &outcome.printer,
                    &outcome.result,
                    outcome.status,
                    outcome.status_raw,
                );
            }
        }
        if outcome.status_query && current {
            self.app.status = outcome.status;
            self.app.status_raw = outcome.status_raw;
            self.app.status_at = Some(SystemTime::now());
            self.status_failed = outcome.result.is_err();
        }
        match outcome.result {
            Ok(()) => match outcome.applied {
                Some(AppliedSettings {
                    settings,
                    description,
                }) if current => {
                    let qualifier = if settings != self.app.settings || !self.text_edits.is_empty()
                    {
                        " as they were when sending began"
                    } else {
                        ""
                    };
                    self.report_success(format!("The printer received {description}{qualifier}."));
                }
                Some(applied) => {
                    let message = format!("{name} received {}.", applied.description);
                    self.app.log.push(LogEntry::info(message.clone()));
                    self.toast(message, true);
                }
                None if current => self.toast(format!("{label}: done"), true),
                None => self.toast(format!("{name}: {label}: done"), true),
            },
            Err(e) if current => self.report_error(format!("{label} failed: {e}")),
            // Another printer is on screen by now.
            Err(e) => self.report_error(format!("{name}: {label} failed: {e}")),
        }
    }

    pub(super) fn finish_windows_task(&mut self, outcome: WindowsOutcome) {
        if let Some(output) = outcome.output {
            self.windows_output = output;
        }
        if let Some(state) = outcome.monitor {
            self.monitor_state = Some(state);
        }
        if outcome.removal_finished && self.jobs.is_running(&JobKey::Enumerate) {
            self.removal_refresh = RemovalRefresh::WaitingForEarlierRefresh;
        } else if outcome.registry_changed {
            if outcome.removal_finished {
                self.removal_refresh = RemovalRefresh::CheckingQueues;
            }
            if self.jobs.is_running(&JobKey::Enumerate) {
                // It may have listed the queues before they were created.
                self.refresh_again = true;
            } else {
                self.refresh();
            }
        }
        if !outcome.ok {
            self.report_error(outcome.message);
        } else if !outcome.quiet {
            self.report_success(outcome.message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{demo_gui, queue_gui, sim, sized};
    use super::*;
    use rongta_app::LogKind;

    #[test]
    fn status_query_runs_as_a_job_and_stores_the_report() {
        let mut gui = demo_gui("status");
        gui.select_printer(0);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.jobs.is_idle());
        let report = gui.app.status.expect("status");
        assert!(report.printer.online);
        assert!(report.paper.near_end);
        assert!(gui.app.last_error.is_none());
    }

    #[test]
    fn failed_operations_reach_the_activity_log() {
        let mut gui = demo_gui("errors");
        gui.select_printer(0);
        gui.start_device_op(
            "Print logo",
            DeviceOp::Logo {
                path: "/nonexistent/logo.png".into(),
                paper_width_mm: 80,
            },
        );
        gui.poll_jobs();
        let last = gui.app.log.last().expect("log entry");
        assert_eq!(last.kind, LogKind::Error);
        assert!(last.message.starts_with("Print logo failed"));
        // Shown once: in the banner, with no toast repeating it.
        assert!(gui
            .app
            .last_error
            .as_deref()
            .is_some_and(|e| e.starts_with("Print logo failed")));
        assert!(gui.toast.is_none());
    }

    #[test]
    fn apply_messages_identify_the_settings_and_the_receiving_printer() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("apply_messages");
        gui.select_printer(0);
        gui.app
            .settings
            .set_text("network_mac", "02-00-00-00-00-01")
            .unwrap();
        let settings = gui.app.settings.clone();
        let other = gui.printer_name(&gui.app.printers[1]);
        let mut check = |op, index: usize, expected: &str| {
            let printer = gui.app.printers[index].clone();
            let outcome = run_device_op(gui.backend.clone(), printer, gui.app.timeout, op);
            assert_eq!(outcome.result, Ok(()));
            gui.finish_device_op("Apply", outcome);
            assert_eq!(gui.toast.take().unwrap().message, expected);
        };
        for group in ConfigGroup::ALL {
            let expected = match group {
                ConfigGroup::BlackMark => "The printer received the black mark settings.",
                ConfigGroup::PaperSave => "The printer received the paper-saving settings.",
                ConfigGroup::PrintWidth => {
                    "The printer received the settings for print width mode."
                }
                ConfigGroup::Ethernet => "The printer received the Ethernet address settings.",
                ConfigGroup::EthernetMac => {
                    "The printer received the Ethernet MAC address settings."
                }
                ConfigGroup::Alarms => "The printer received the sound and light alarm settings.",
            };
            check(DeviceOp::ApplyGroup(settings.clone(), group), 0, expected);
        }
        check(
            DeviceOp::Apply(settings.clone()),
            0,
            "The printer received the profile's mode settings.",
        );
        check(
            DeviceOp::Apply(settings.clone()),
            1,
            &format!("{other} received the profile's mode settings."),
        );
        check(
            DeviceOp::ApplyGroup(settings.clone(), ConfigGroup::Ethernet),
            1,
            &format!("{other} received the Ethernet address settings."),
        );
        let mut changed = settings;
        changed
            .set_text("network_mac", "02-00-00-00-00-02")
            .unwrap();
        check(
            DeviceOp::ApplyGroup(changed.clone(), ConfigGroup::EthernetMac),
            0,
            "The printer received the Ethernet MAC address settings as they were when sending began.",
        );
        check(
            DeviceOp::Apply(changed),
            0,
            "The printer received the profile's mode settings as they were when sending began.",
        );
    }

    #[test]
    fn results_of_another_printer_name_it() {
        let mut gui = demo_gui("other_result");
        gui.select_printer(0);
        let printer = gui.app.printers[0].clone();
        let name = gui.printer_name(&printer);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.select_printer(1);
        gui.poll_jobs();
        // The answer belongs to the first printer, not to the one shown.
        assert!(gui.app.status.is_none());
        let message = gui.toast.take().unwrap().message;
        assert!(message.starts_with(&name), "{message}");

        gui.select_printer(0);
        sim(&gui).fail_after(Some(0));
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        gui.select_printer(1);
        gui.poll_jobs();
        let error = gui.app.last_error.take().unwrap();
        assert!(
            error.starts_with(&format!("{name}: Initialize failed")),
            "{error}"
        );
        // The log says for every line which printer it is about.
        assert!(gui.app.log.last().unwrap().message.starts_with(&name));
    }

    #[test]
    fn a_failed_status_query_shows_no_older_answer() {
        let mut gui = demo_gui("status_failed");
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.app.status.is_some() && !gui.status_failed);
        sim(&gui).set_state(rongta_app::sim::SimState::Silent);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.app.status.is_none() && gui.status_failed);
        gui.select_printer(1);
        assert!(!gui.status_failed, "the failure was the other printer's");
    }

    #[test]
    fn closing_waits_for_everything_that_writes_to_a_printer() {
        let mut gui = demo_gui("closing_ops");
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        assert!(gui.jobs.blocks_closing().is_none());
        gui.poll_jobs();
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        assert!(gui.jobs.blocks_closing().is_some());
        gui.poll_jobs();
        assert!(gui.jobs.blocks_closing().is_none());
    }

    #[test]
    fn queues_created_during_a_refresh_are_listed_after_it() {
        let (mut gui, windows) = queue_gui("refresh_again", &[]);
        let printer = gui.app.printers[0].clone();
        gui.jobs.running.insert(JobKey::Enumerate, "Refresh".into());
        windows
            .queues
            .lock()
            .unwrap()
            .push(super::super::testing::rongta_queue("New", "USB001"));
        gui.finish_windows_task(WindowsOutcome {
            message: "Installed".into(),
            ok: true,
            registry_changed: true,
            ..Default::default()
        });
        assert!(gui.refresh_again);
        assert!(gui.queues_of(&printer).is_empty());
        gui.jobs.finished(&JobKey::Enumerate);
        gui.refresh();
        gui.poll_jobs();
        // The demo backend has printers without a USB port, so look at the list.
        assert!(gui
            .windows_queues
            .as_ref()
            .unwrap()
            .iter()
            .any(|q| q.name == "New"));
        assert!(!gui.refresh_again);
    }

    #[test]
    fn the_window_searches_before_it_says_that_there_is_no_printer() {
        let mut gui = demo_gui("searching");
        gui.app.printers.clear();
        gui.app.selected = None;
        gui.searched = false;
        assert!(gui.searching());
        // A change would belong to no printer and could not be saved.
        gui.tab = super::super::Tab::Settings;
        let ctx = eframe::egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(sized(1180.0, 760.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        let mut nodes = update.nodes.iter().map(|(_, node)| node);
        assert!(nodes
            .find(|node| node.label() == Some("Defaults"))
            .unwrap()
            .is_disabled());
        gui.refresh();
        gui.poll_jobs();
        assert!(!gui.searching());
        // A search that fails is over as well.
        gui.searched = false;
        gui.job_failed(&JobKey::Enumerate, "Refresh failed: panic".into());
        assert!(!gui.searching());
    }

    #[test]
    fn the_activity_log_has_a_limit() {
        let mut gui = demo_gui("log_limit");
        for i in 0..LOG_LIMIT + 5 {
            gui.app.log.push(LogEntry::info(i.to_string()));
        }
        gui.poll_jobs();
        assert_eq!(gui.app.log.len(), LOG_LIMIT);
        assert_eq!(
            gui.app.log.last().unwrap().message,
            (LOG_LIMIT + 4).to_string()
        );
    }

    #[test]
    fn one_operation_per_device_at_a_time() {
        let mut gui = demo_gui("busy");
        gui.select_printer(0);
        let key = JobKey::device(gui.app.selected_printer().unwrap());
        gui.jobs.running.insert(key, "Something".into());
        assert!(!gui.device_ready());
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        // Refused: nothing new queued.
        assert!(gui.jobs.rx.try_recv().is_err());
        assert!(gui.toast.as_ref().is_some_and(|t| !t.ok));
    }
}
