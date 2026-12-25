//! The Windows printers tab: driver and queue installation.

use eframe::egui;
use egui::RichText;

#[cfg(windows)]
use super::dialogs::Confirm;
#[cfg(any(windows, test))]
use super::jobs::WindowsOutcome;
#[cfg(windows)]
use super::jobs::{JobKey, JobOutput};
use super::style::warning_ui;
#[cfg(windows)]
use super::style::SUCCESS;
use super::RongtaGui;

#[cfg(windows)]
fn monitor_state() -> Result<bool, String> {
    rongta_driver::install::monitor_registered().map_err(|e| e.to_string())
}

impl RongtaGui {
    pub(super) fn windows_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Windows printers");
        ui.label(
            "Install the UniDrv driver and create one queue per connected printer on its \
             Windows USB port. You can adjust queue settings in Windows printer properties.",
        );
        ui.separator();
        ui.label(RichText::new("Driver variants").strong());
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
        ui.label(format!(
            "{} setting(s) of this printer are exposed in the Windows property sheets.",
            self.app.settings.gpd_features().len() + self.app.settings.action_gpd_features().len()
        ));
        ui.separator();
        #[cfg(windows)]
        self.windows_controls(ui);
        #[cfg(not(windows))]
        {
            warning_ui(ui, "This page is available in the Windows build only.", "");
            ui.label("The GUI and the settings pages work on every platform; driver and queue installation needs Windows.");
        }
    }

    #[cfg(windows)]
    fn windows_controls(&mut self, ui: &mut egui::Ui) {
        let busy = self.jobs.is_running(&JobKey::Windows);
        if self.monitor_state.is_none() && !busy {
            self.check_monitor();
        }
        let busy = self.jobs.is_running(&JobKey::Windows);
        ui.horizontal(|ui| {
            ui.label("Port monitor:");
            match &self.monitor_state {
                None => {
                    ui.label(RichText::new("checking...").weak());
                }
                // Queues print through Windows' own USB port monitor
                // (USB001, ...). Only an old wrongta monitor still
                // registered is worth a note.
                Some(Ok(false)) => {
                    ui.colored_label(SUCCESS, "No port monitor needed (Windows USB port)");
                }
                Some(Ok(true)) => {
                    warning_ui(
                        ui,
                        "an old wrongta port monitor is still registered",
                        "wrongta-tool monitor uninstall removes it",
                    );
                }
                Some(Err(e)) => {
                    warning_ui(ui, "unknown", &e.to_string());
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("Check")).clicked() {
                self.check_monitor();
            }
            if busy {
                ui.spinner();
            }
        });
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
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Install driver + create queues"))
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
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                ui.label(RichText::new(&self.windows_output).monospace());
            });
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
        self.start_windows_change("Installing Windows printers", move || {
            let report = rongta_driver::install::install_all(&printers);
            let ok = report.ok();
            let message = if ok {
                format!(
                    "Windows printers installed ({} queue(s))",
                    report.queues.len()
                )
            } else {
                "Installation had errors; see the Windows printers page".to_string()
            };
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
                        "no Rongta queues".into()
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
            Self::removal_outcome(rongta_driver::install::remove_all_queues())
        });
    }

    // A failed removal can still change the list because some queues may be gone.
    #[cfg(any(windows, test))]
    fn removal_outcome(result: Result<Vec<String>, String>) -> WindowsOutcome {
        match result {
            Ok(removed) => WindowsOutcome {
                output: Some(if removed.is_empty() {
                    "no Rongta queues".into()
                } else {
                    format!("removed:\n{}", removed.join("\n"))
                }),
                message: format!("Removed {} queue(s)", removed.len()),
                ok: true,
                registry_changed: true,
                removal_finished: true,
                ..Default::default()
            },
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

        gui.finish_windows_task(RongtaGui::removal_outcome(Ok(vec![queues[0].name.clone()])));
        gui.poll_jobs();
        assert!(gui.queue_panel.queue.is_none());
        assert!(gui.queue_panel.view.is_none());
        assert!(gui.queue_panel.edits.is_empty());
    }

    #[test]
    fn queue_removal_refreshes_the_list_even_after_an_error() {
        let mut gui = demo_gui("removal");
        for result in [Ok(Vec::new()), Err("Access denied.".to_string())] {
            gui.windows_queues = Ok(vec![rongta_queue("Q", "USB001")]);
            gui.finish_windows_task(RongtaGui::removal_outcome(result));
            assert!(gui.jobs.is_running(&JobKey::Enumerate));
            gui.poll_jobs();
            assert_eq!(gui.windows_queues, Ok(Vec::new()));
        }
    }
}
