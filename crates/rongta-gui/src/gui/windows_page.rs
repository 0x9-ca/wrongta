//! The Windows printers tab: driver and queue installation.

use eframe::egui;
use egui::RichText;

#[cfg(any(windows, test))]
use rongta_driver::{queues::QueueRemovals, report::InstallReport};
#[cfg(any(windows, test))]
use rongta_usb::UsbPrinter;

#[cfg(windows)]
use super::dialogs::Confirm;
use super::frame::wide;
#[cfg(any(windows, test))]
use super::jobs::WindowsOutcome;
#[cfg(windows)]
use super::jobs::{JobKey, JobOutput};
use super::style::warning_ui;
#[cfg(windows)]
use super::style::WARNING;
use super::RongtaGui;
#[cfg(any(windows, test))]
use crate::pages::counted;

/// Shown before an installation that Windows would refuse.
#[cfg(windows)]
const NOT_ELEVATED: &str =
    "Installing needs administrator rights, and Wrongta was started without \
                            them. Close it, right-click its icon, choose \"Run as \
                            administrator\" and come back to this page.";

#[cfg(any(windows, test))]
const NO_QUEUES: &str = "There are no Rongta queues.";

#[cfg(windows)]
fn monitor_state() -> Result<bool, String> {
    rongta_driver::install::monitor_registered().map_err(|e| e.to_string())
}

/// What an installation for `printers` did, and whether that is what the user
/// asked for. The reasons are in the text of the report on this page.
#[cfg(any(windows, test))]
fn installation_result(report: &InstallReport, printers: &[UsbPrinter]) -> (String, bool) {
    if !report.ok() {
        return (
            "Installation had errors; see the Windows printers page".into(),
            false,
        );
    }
    if !report.queues.is_empty() {
        let queues = counted(report.queues.len(), "queue");
        return (format!("The driver and {queues} are installed."), true);
    }
    let driver = !report.drivers.is_empty() || !report.kept_drivers.is_empty();
    let (message, ok) = if printers.is_empty() {
        (
            "The driver is installed. No queue was created, because no supported printer is \
             connected.",
            true,
        )
    } else if driver {
        (
            "The driver is installed, but no queue was created for any connected printer. The \
             Windows printers page says why.",
            false,
        )
    } else {
        (
            "No driver or queue was installed, because the drivers fit no connected printer. The \
             Windows printers page says why.",
            false,
        )
    };
    (message.into(), ok)
}

impl RongtaGui {
    pub(super) fn windows_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Driver and queues");
        ui.label(
            "Other programs print through Windows. For that, Windows needs the driver and a \
             print queue for each connected printer. The settings of a queue are on the page \
             Settings, under Windows queue settings.",
        );
        ui.separator();
        ui.label(RichText::new("Driver variants").strong());
        wide(ui, "driver_variants", |ui| {
            egui::Grid::new("driver_variants")
                .num_columns(4)
                .spacing([18.0, 2.0])
                .show(ui, |ui| {
                    for variant in rongta_driver::DRIVER_VARIANTS {
                        ui.label(variant.name);
                        ui.label(format!("{} mm", variant.paper_width_mm));
                        ui.label(format!("{} dpi", variant.dpi));
                        ui.label(format!("{} dots", variant.max_dots));
                        ui.end_row();
                    }
                });
        });
        ui.separator();
        #[cfg(windows)]
        self.windows_controls(ui);
        #[cfg(not(windows))]
        {
            warning_ui(ui, "The driver and the queues can be installed only on Windows.", "");
        }
    }

    #[cfg(windows)]
    fn windows_controls(&mut self, ui: &mut egui::Ui) {
        let busy = self.jobs.is_running(&JobKey::Windows);
        if self.monitor_state.is_none() && !busy {
            self.check_monitor();
        }
        let busy = self.jobs.is_running(&JobKey::Windows);
        // Queues print through Windows' own USB port monitor (USB001, ...), so
        // only what an old version left behind is worth a line.
        let left_over = match &self.monitor_state {
            None | Some(Ok(false)) => None,
            Some(Ok(true)) => Some((
                "The port monitor of an old Wrongta version is still installed.",
                "It is not needed any more. This command removes it: wrongta-tool monitor \
                 uninstall"
                    .to_string(),
            )),
            Some(Err(e)) => Some((
                "Cannot see whether an old Wrongta version left its port monitor behind.",
                e.clone(),
            )),
        };
        if let Some((title, detail)) = left_over {
            warning_ui(ui, title, &detail);
            if ui
                .add_enabled(!busy, egui::Button::new("Check again"))
                .clicked()
            {
                self.check_monitor();
            }
        }
        let install_dir = rongta_driver::install::install_dir();
        let source_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.to_path_buf()));
        ui.label(
            RichText::new(format!(
                "The driver and the queues are installed from the Rongta program folder ({}). The \
                 program files are first copied there from the folder of this program ({}); only \
                 run the installation from a folder that only administrators can change.",
                install_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|e| e.clone()),
                source_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "unknown".into()),
            ))
            .small()
            .weak(),
        );
        // Every step of an installation would be refused, one after the
        // other. When Windows does not say, the installation is tried.
        let refused = self.elevated == Some(false);
        if refused {
            ui.label(RichText::new(NOT_ELEVATED).color(WARNING));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !busy && !refused,
                    egui::Button::new("Install driver + create queues"),
                )
                .on_disabled_hover_text(if refused {
                    NOT_ELEVATED
                } else {
                    "Another task is still running"
                })
                .clicked()
            {
                self.install_all();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("List queues"))
                .clicked()
            {
                self.list_queues();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Remove all Rongta queues"))
                .clicked()
            {
                self.confirm = Some(Confirm::RemoveQueues);
            }
            if busy {
                ui.spinner();
            }
        });
        ui.separator();
        // The page scrolls, so the whole text can be read.
        if !self.windows_output.is_empty() {
            if ui.small_button("Copy text").clicked() {
                ui.ctx().copy_text(self.windows_output.clone());
            }
            ui.label(RichText::new(&self.windows_output).monospace());
        }
    }

    #[cfg(windows)]
    fn start_windows_task(
        &mut self,
        label: &str,
        work: impl FnOnce() -> WindowsOutcome + Send + 'static,
    ) {
        if let Err(e) = self
            .jobs
            .start(JobKey::Windows, label, move || JobOutput::Windows(work()))
        {
            self.toast(e, false);
        }
    }

    /// [`Self::start_windows_task`] for a task that changes Windows.
    #[cfg(windows)]
    fn start_windows_change(
        &mut self,
        label: &str,
        work: impl FnOnce() -> WindowsOutcome + Send + 'static,
    ) {
        if let Err(e) = self
            .jobs
            .start_must_finish(JobKey::Windows, label, move || JobOutput::Windows(work()))
        {
            self.toast(e, false);
        }
    }

    #[cfg(windows)]
    fn check_monitor(&mut self) {
        self.start_windows_task("Checking the port monitor", || WindowsOutcome {
            ok: true,
            quiet: true,
            monitor: Some(monitor_state()),
            ..Default::default()
        });
    }

    #[cfg(windows)]
    fn install_all(&mut self) {
        let printers = self.app.printers.clone();
        let backend = self.backend.clone();
        self.start_windows_change("Installing Windows printers", move || {
            // The list on screen can be old. Queues made from it would print
            // to a port that has no printer or another one now.
            match backend.make().printers() {
                Ok(now) if rongta_driver::queues::printers_changed(&printers, &now) => {
                    return WindowsOutcome {
                        message: "Nothing was installed, because other printers are connected \
                                  than the ones in the list. The list is read again now. Check \
                                  it, then press Install again."
                            .into(),
                        registry_changed: true,
                        ..Default::default()
                    };
                }
                Ok(_) => {}
                Err(e) => {
                    return WindowsOutcome {
                        message: format!(
                            "Nothing was installed, because the printers could not be read: {e}"
                        ),
                        ..Default::default()
                    };
                }
            }
            let report = rongta_driver::install::install_all(&printers);
            let (message, ok) = installation_result(&report, &printers);
            WindowsOutcome {
                output: Some(report.summary()),
                message,
                ok,
                monitor: Some(monitor_state()),
                registry_changed: true,
                ..Default::default()
            }
        });
    }

    #[cfg(windows)]
    fn list_queues(&mut self) {
        self.start_windows_task(
            "Listing queues",
            || match rongta_driver::install::list_queues() {
                Ok(queues) => WindowsOutcome {
                    output: Some(if queues.is_empty() {
                        NO_QUEUES.into()
                    } else {
                        queues.join("\n")
                    }),
                    ok: true,
                    quiet: true,
                    ..Default::default()
                },
                Err(e) => WindowsOutcome {
                    output: Some(e.clone()),
                    message: format!("Listing queues failed: {e}"),
                    ..Default::default()
                },
            },
        );
    }

    #[cfg(windows)]
    pub(super) fn remove_queues(&mut self) {
        self.start_windows_change("Removing queues", || {
            Self::removal_outcome(rongta_driver::install::remove_rongta_queues())
        });
    }

    // A failed removal can still change the list because some queues may be gone.
    #[cfg(any(windows, test))]
    fn removal_outcome(result: Result<QueueRemovals, String>) -> WindowsOutcome {
        match result {
            Ok(removals) => {
                let lines = removals.lines();
                let removed = removals.removed.len();
                let left = removals.pending.len() + removals.failed.len();
                WindowsOutcome {
                    output: Some(if lines.is_empty() {
                        NO_QUEUES.into()
                    } else {
                        lines.join("\n")
                    }),
                    message: if removals.complete() {
                        format!("Removed {}.", counted(removed, "queue"))
                    } else {
                        format!(
                            "Removed {}. {left} could not be removed yet; see the Windows \
                             printers page.",
                            counted(removed, "queue")
                        )
                    },
                    ok: removals.complete(),
                    registry_changed: true,
                    removal_finished: true,
                    ..Default::default()
                }
            }
            Err(e) => WindowsOutcome {
                output: Some(e.clone()),
                message: format!("Removing queues failed: {e}"),
                registry_changed: true,
                removal_finished: true,
                ..Default::default()
            },
        }
    }

    #[cfg(not(windows))]
    pub(super) fn remove_queues(&mut self) {
        self.toast("Queues can only be removed on Windows", false);
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::{JobKey, JobOutput};
    use super::super::testing::{demo_gui, on_usb_ports, queue_read, rongta_queue};
    use super::*;

    #[test]
    fn removal_clears_edits_only_when_a_fresh_list_confirms_deletion() {
        let mut gui = demo_gui("removal_edits");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));

        // Supply the Windows results in place of the demo backend's empty list.
        for list in [Err("Access denied.".into()), Ok(queues.clone())] {
            gui.finish_windows_task(RongtaGui::removal_outcome(Err("Access denied.".into())));
            let done = gui.jobs.rx.try_recv().unwrap();
            gui.jobs.running.remove(&done.key);
            gui.finish_job("Refresh", JobOutput::Enumerated(Ok(Vec::new()), list));
            assert_eq!(
                gui.queue_panel.queue,
                Some(Ok(Some(queues[0].name.clone())))
            );
            assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
        }

        gui.finish_windows_task(RongtaGui::removal_outcome(Ok(QueueRemovals {
            removed: vec![queues[0].name.clone()],
            ..Default::default()
        })));
        gui.poll_jobs();
        assert!(gui.queue_panel.queue.is_none());
        assert!(gui.queue_panel.view.is_none());
        assert!(gui.queue_panel.edits.is_empty());
    }

    /// That list may still hold the queues.
    #[test]
    fn a_removal_during_a_refresh_is_followed_by_another_one() {
        let mut gui = demo_gui("removal_during_refresh");
        let queues = vec![rongta_queue("Q", "USB001")];
        gui.jobs
            .start(JobKey::Enumerate, "Refresh", move || {
                JobOutput::Enumerated(Ok(Vec::new()), Ok(queues))
            })
            .unwrap();
        gui.finish_windows_task(RongtaGui::removal_outcome(Ok(QueueRemovals::default())));
        gui.poll_jobs();
        assert_eq!(gui.windows_queues, Ok(Vec::new()));
        assert!(gui.jobs.is_idle());
    }

    #[test]
    fn an_installation_says_what_was_installed() {
        let printers = demo_gui("installation").app.printers;
        let drivers = || vec!["Rongta Receipt 80mm".to_string()];
        let said = |report: &InstallReport, printers: &[UsbPrinter]| {
            let (message, ok) = installation_result(report, printers);
            (message.contains("is installed"), message.contains("is connected"), ok)
        };

        let added = InstallReport {
            drivers: drivers(),
            ..Default::default()
        };
        let kept = InstallReport {
            kept_drivers: drivers(),
            ..Default::default()
        };
        for report in [&added, &kept] {
            assert_eq!(said(report, &[]), (true, true, true));
            assert_eq!(said(report, &printers), (true, false, false));
        }

        // An impact printer gets no driver and no queue.
        let mut impact = printers[0].clone();
        impact.model = Some("RP76III".into());
        assert!(rongta_driver::models::variants_for([&impact]).is_empty());
        let nothing = InstallReport {
            warnings: vec!["no queue for the RP76III".into()],
            ..Default::default()
        };
        assert!(nothing.ok());
        assert_eq!(said(&nothing, &[impact]), (false, false, false));

        let queue = InstallReport {
            queues: vec!["Kitchen".into()],
            ..added
        };
        assert_eq!(
            installation_result(&queue, &printers),
            ("The driver and 1 queue are installed.".into(), true)
        );
        let failed = InstallReport {
            errors: vec!["access denied".into()],
            ..queue
        };
        assert!(!installation_result(&failed, &printers).1);
    }

    #[test]
    fn a_removal_names_the_queues_that_are_left() {
        let outcome = RongtaGui::removal_outcome(Ok(QueueRemovals {
            removed: vec!["A".into()],
            failed: vec!["B: access denied".into()],
            ..Default::default()
        }));
        assert!(!outcome.ok);
        assert!(outcome.message.contains("1 could not be removed"));
        let output = outcome.output.unwrap();
        assert!(output.contains("removed queue A") && output.contains("B: access denied"));
    }

    #[test]
    fn queue_removal_refreshes_the_list_even_after_an_error() {
        let mut gui = demo_gui("removal");
        let failed = QueueRemovals {
            failed: vec!["Q: access denied".into()],
            ..Default::default()
        };
        for result in [
            Ok(QueueRemovals::default()),
            Ok(failed),
            Err("Access denied.".to_string()),
        ] {
            gui.windows_queues = Ok(vec![rongta_queue("Q", "USB001")]);
            gui.finish_windows_task(RongtaGui::removal_outcome(result));
            assert!(gui.jobs.is_running(&JobKey::Enumerate));
            gui.poll_jobs();
            assert_eq!(gui.windows_queues, Ok(Vec::new()));
        }
    }
}
