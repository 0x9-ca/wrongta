//! Starting operations on a printer and applying the results of all jobs.

use std::panic::{catch_unwind, AssertUnwindSafe};

use rongta_app::LogEntry;
use rongta_image::stored_logos;
use rongta_usb::{normalize_device_key, UsbPrinter};

use super::jobs::{
    run_device_op, AppliedSettings, DeviceOp, DeviceOutcome, JobKey, JobOutput, RemovalRefresh,
    WindowsOutcome,
};
use super::logos::{LogoAction, LogoChange, LogoDraft};
use super::queue_panel::QueuePanel;
use super::RongtaGui;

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
        self.report_error(error);
    }

    pub(super) fn refresh(&mut self) {
        self.pending_logo = None;
        let kind = self.backend;
        if let Err(e) = self.jobs.start(JobKey::Enumerate, "Refresh", move || {
            let printers = kind.make().printers();
            JobOutput::Enumerated(printers, kind.queues())
        }) {
            self.toast(e, false);
        }
    }

    /// Start `op` on the selected printer.
    pub(super) fn start_device_op(&mut self, label: &str, op: DeviceOp) {
        self.pending_logo = None;
        let invalid = match &op {
            DeviceOp::Apply(_) => !self.text_edits.is_empty(),
            DeviceOp::ApplyGroup(_, group) => !self.group_valid(*group),
            _ => false,
        };
        if invalid {
            self.pending_group = None;
            self.report_error("Correct the fields with errors before sending settings.");
            return;
        }
        let printer = match self.app.require_printer() {
            Ok(p) => p.clone(),
            Err(e) => {
                self.toast(e, false);
                return;
            }
        };
        let (kind, timeout) = (self.backend, self.app.timeout);
        let dir = self.app.settings_dir.clone();
        let result = self.jobs.start(JobKey::device(&printer), label, move || {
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
        if let Err(e) = result {
            self.toast(e, false);
        }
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
            match done.output {
                Ok(output) => self.finish_job(&done.label, output),
                Err(panic) => self.job_failed(&done.key, format!("{} failed: {panic}", done.label)),
            }
            if done.key == JobKey::Enumerate
                && self.removal_refresh == RemovalRefresh::WaitingForEarlierRefresh
            {
                self.removal_refresh = RemovalRefresh::CheckingQueues;
                self.refresh();
            }
        }
    }

    pub(super) fn finish_job(&mut self, label: &str, output: JobOutput) {
        match output {
            JobOutput::Enumerated(printers, queues) => {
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
            JobOutput::Device(outcome) => self.finish_device_op(label, *outcome),
            JobOutput::Windows(outcome) => self.finish_windows_task(outcome),
            JobOutput::Queue(outcome) => self.finish_queue_job(outcome),
        }
    }

    fn finish_device_op(&mut self, label: &str, outcome: DeviceOutcome) {
        self.app.log.extend(outcome.log);
        if let Some(attempt) = outcome.logos {
            self.finish_logos(outcome.printer, attempt, outcome.storage_error);
            return;
        }
        let current = self.is_selected(&outcome.printer);
        if outcome.status_query && current {
            self.app.status = outcome.status;
            self.app.status_raw = outcome.status_raw;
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
                    let message = format!(
                        "{} received {}.",
                        self.printer_name(&outcome.printer),
                        applied.description
                    );
                    self.app.log.push(LogEntry::info(message.clone()));
                    self.toast(message, true);
                }
                None => self.toast(format!("{label}: done"), true),
            },
            Err(e) => self.report_error(format!("{label} failed: {e}")),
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
            self.refresh();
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
    use super::super::jobs::BackendKind;
    use super::super::testing::demo_gui;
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
            let outcome = run_device_op(BackendKind::Demo, printer, gui.app.timeout, op);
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
