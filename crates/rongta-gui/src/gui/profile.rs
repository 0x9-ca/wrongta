//! Loading, saving, importing and exporting the saved settings.

use rongta_app::LogEntry;
use rongta_settings::{PrinterSettings, SettingValue};

use super::RongtaGui;

impl RongtaGui {
    pub(super) fn clear_setting_edits(&mut self) {
        self.pending_group = None;
        self.text_edits.clear();
    }

    pub(super) fn reset_settings(&mut self) {
        self.app.reset_settings();
        self.clear_setting_edits();
    }

    pub(super) fn edit_setting(
        &mut self,
        id: &'static str,
        value: SettingValue,
    ) -> Result<(), String> {
        if self
            .pending_group
            .is_some_and(|group| group.ids().contains(&id))
        {
            self.pending_group = None;
        }
        self.app.set_setting(id, value)
    }

    pub(super) fn group_valid(&self, group: rongta_settings::ConfigGroup) -> bool {
        group
            .ids()
            .iter()
            .all(|id| !self.text_edits.contains_key(*id))
    }

    /// Reload the stored settings of the selected printer.
    pub(super) fn reload_settings(&mut self) {
        let Ok(port) = self.app.require_printer().map(|p| p.port_name.clone()) else {
            return;
        };
        let (settings, source) = match self.app.load_profile(&port) {
            Some(p) => (self.app.take_profile(p), "saved settings"),
            None => match self.app.load_default_profile() {
                Some(p) => (self.app.take_profile(p), "default profile"),
                None => {
                    self.app.load_warnings.clear();
                    (PrinterSettings::default(), "defaults")
                }
            },
        };
        self.app.settings = settings;
        self.app.dirty = false;
        self.clear_setting_edits();
        self.loaded_port = Some(port.clone());
        if self.app.load_warnings.is_empty() {
            self.toast(format!("Loaded the {source} for {port}"), true);
        } else {
            self.report_load_warnings();
        }
    }

    /// Tell the user that some saved values could not be loaded.
    pub(super) fn report_load_warnings(&mut self) {
        let n = self.app.load_warnings.len();
        if n > 0 {
            self.toast(
                format!(
                    "{n} saved setting(s) could not be loaded and use their defaults; see \
                     Activity"
                ),
                false,
            );
        }
    }

    /// Save the settings of the selected printer (this program's INI only).
    /// Returns false when nothing was saved.
    pub(super) fn save_settings(&mut self) -> bool {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before saving.");
            return false;
        }
        if let Err(e) = self.app.require_printer().map(|_| ()) {
            self.report_error(e);
            return false;
        }
        if let Err(e) = self.app.save_settings() {
            self.report_error(format!("Save failed: {e}"));
            return false;
        }
        self.report_success("Settings saved");
        true
    }

    pub(super) fn export_ini(&mut self) {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before exporting.");
            return;
        }
        let path = self.ini_path.clone();
        let text = if self.export_secrets {
            self.app.settings.to_ini()
        } else {
            self.app.settings.to_ini_without_secrets()
        };
        match std::fs::write(&path, text) {
            Ok(()) => self.report_success(format!("Wrote {path}")),
            Err(e) => self.report_error(format!("Cannot write {path}: {e}")),
        }
    }

    pub(super) fn import_ini(&mut self) {
        let path = self.ini_path.clone();
        match std::fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read {path}: {e}"))
            .and_then(|text| PrinterSettings::from_ini_with_notes(&text))
        {
            Ok((settings, notes)) => {
                self.app.settings = settings;
                self.app.dirty = true;
                self.clear_setting_edits();
                let count = notes.len();
                for note in notes {
                    self.app.log.push(LogEntry::info(note));
                }
                let mut message = format!("Wrongta imported {path} without saving the changes.");
                if count > 0 {
                    let noun = if count == 1 { "setting" } else { "settings" };
                    message.push_str(&format!(
                        " The import skipped {count} {noun} managed by the Windows queue."
                    ));
                }
                self.report_success(message);
            }
            Err(e) => self.report_error(format!("Import failed: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::DeviceOp;
    use super::super::settings_page::Part;
    use super::super::testing::{demo_gui, draw_once, sized};
    use super::super::Tab;
    use super::*;
    use eframe::egui;
    use rongta_settings::Section;

    #[test]
    fn import_logs_skipped_settings_and_reports_the_count() {
        let mut gui = demo_gui("import");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        let path = gui.app.settings_dir.join("import.ini");
        std::fs::write(
            &path,
            "[base]\ndensity=3\nfont=1\n[paper]\nline_spacing=30\n",
        )
        .unwrap();
        gui.ini_path = path.display().to_string();
        let start = gui.app.log.len();
        gui.pending_group = Some(rongta_settings::ConfigGroup::Ethernet);
        gui.import_ini();
        assert_eq!(gui.pending_group, None);
        assert_eq!(gui.app.settings.get_u32("density"), 3);
        assert!(gui.app.dirty);
        let entries = &gui.app.log[start..];
        assert!(entries[0].message.contains("font"));
        assert!(entries[1].message.contains("line_spacing"));
        let toast = gui.toast.as_ref().unwrap();
        assert!(toast.ok);
        assert!(toast
            .message
            .contains("skipped 2 settings managed by the Windows queue"));
    }

    #[test]
    fn save_writes_only_this_programs_own_settings() {
        let mut gui = demo_gui("ownsave");
        let port = gui.app.printers[0].port_name.clone();
        gui.app
            .set_setting("density", SettingValue::Number(7))
            .unwrap();
        gui.app.dirty = true;
        assert!(gui.save_settings());
        // The saved settings are this program's INI file. The legacy Ports
        // store is neither written nor mentioned.
        assert!(gui.app.settings_path(&port).is_file());
        let toast = gui.toast.as_ref().expect("a toast");
        assert!(toast.ok);
        assert_eq!(toast.message, "Settings saved");
        assert!(!gui
            .app
            .log
            .iter()
            .any(|e| e.message.contains("Windows printer setting")));
        // Selecting the printer again loads the same values from the INI.
        gui.select_printer(1);
        gui.select_printer(0);
        assert_eq!(
            gui.app.settings.get("density"),
            Some(&SettingValue::Number(7))
        );
    }

    #[test]
    fn confirmation_expires_when_the_printer_or_group_values_change() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("confirmation");
        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.select_printer(1);
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.reload_settings();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.reset_settings();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        let dhcp = gui.app.settings.get_bool("network_dhcp");
        gui.edit_setting("network_dhcp", SettingValue::Bool(!dhcp))
            .unwrap();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.edit_setting("network_ip", SettingValue::Text("192.0.2.1".into()))
            .unwrap();
        assert_eq!(gui.pending_group, None);
    }

    #[test]
    fn invalid_text_prevents_export_from_overwriting_a_file() {
        let mut gui = demo_gui("invalid_export");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        let path = gui.app.settings_dir.join("export.ini");
        std::fs::write(&path, "preserved").unwrap();
        gui.ini_path = path.to_str().unwrap().to_owned();
        gui.text_edits
            .insert("network_ip", ("192.0.".into(), "Invalid address.".into()));
        gui.export_ini();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "preserved");
        assert_eq!(
            gui.app.last_error.as_deref(),
            Some("Correct the highlighted fields before exporting.")
        );
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn invalid_text_blocks_its_group_and_whole_profile_operations() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("invalidgroup");
        gui.tab = Tab::Settings;
        gui.settings_section = Section::Communication;
        gui.settings_part = Part::Network;
        gui.pending_group = Some(ConfigGroup::Ethernet);
        let text = "192.0.".to_string();
        let error = gui
            .app
            .set_setting("network_ip", SettingValue::Text(text.clone()))
            .unwrap_err();
        gui.text_edits.insert("network_ip", (text, error));
        draw_once(&mut gui, &egui::Context::default(), sized(1180.0, 760.0));
        assert_eq!(gui.pending_group, None);
        assert!(!gui.group_valid(ConfigGroup::Ethernet));
        assert!(gui.group_valid(ConfigGroup::EthernetMac));
        assert!(!gui.save_settings());
        gui.start_device_op("Apply settings", DeviceOp::Apply(gui.app.settings.clone()));
        assert!(gui.jobs.is_idle());
        assert!(gui.app.last_error.is_some());
    }

    #[cfg(not(windows))]
    #[test]
    fn saving_without_a_windows_port_reports_success() {
        let mut gui = demo_gui("save");
        gui.select_printer(0);
        gui.app.dirty = true;
        assert!(gui.save_settings());
        assert!(!gui.app.has_unsaved_changes());
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        let _ = std::fs::remove_dir_all(&gui.app.settings_dir);
    }
}
