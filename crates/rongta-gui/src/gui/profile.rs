//! Loading, saving, importing and exporting the saved settings.

use std::path::{Path, PathBuf};

use rongta_app::backup::SettingChange;
use rongta_app::user_files::{self, Readers, WriteMode};
use rongta_app::LogEntry;
use rongta_settings::{PrinterSettings, SettingValue};

use super::dialogs::Confirm;
use super::RongtaGui;
use crate::pages::files::{full_path, typed_path};
use crate::pages::{counted, printable_dots};

/// A settings file that was read and waits for the user's agreement.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Import {
    pub(super) path: PathBuf,
    /// The settings shown now with the values of the file.
    pub(super) settings: PrinterSettings,
    pub(super) changes: Vec<SettingChange>,
    /// Lines of the file that cannot be used.
    pub(super) problems: Vec<String>,
    /// Lines that were skipped on purpose.
    pub(super) notes: Vec<String>,
}

impl RongtaGui {
    pub(super) fn clear_setting_edits(&mut self) {
        self.pending_group = None;
        self.text_edits.clear();
    }

    /// Set every setting to its default, for a printer model with a known
    /// paper width including that width.
    pub(super) fn reset_settings(&mut self) {
        self.app.reset_settings();
        self.use_model_paper_width();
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
        self.app.set_setting(id, value).map_err(|e| {
            // The library names the setting as a settings file does.
            let label = rongta_settings::def(id).map_or(id, |def| def.label);
            e.replacen(id, label, 1)
        })
    }

    pub(super) fn group_valid(&self, group: rongta_settings::ConfigGroup) -> bool {
        group
            .ids()
            .iter()
            .all(|id| !self.text_edits.contains_key(*id))
    }

    /// Load the saved settings again, after a question when that would
    /// discard changes.
    pub(super) fn request_reload(&mut self) {
        if self.has_unsaved_settings() {
            self.confirm = Some(Confirm::LoadSettings);
        } else {
            self.reload_settings();
        }
    }

    /// Reload the stored settings of the selected printer.
    pub(super) fn reload_settings(&mut self) {
        if let Err(e) = self.app.reload_settings() {
            self.report_error(e);
            return;
        }
        self.clear_setting_edits();
        self.settings_loaded();
        let name = match self.app.selected_printer() {
            Some(printer) => self.printer_name(printer),
            None => return,
        };
        let source = match self.app.settings_source() {
            Some(path) if path == self.app.default_profile_path() => "default profile",
            Some(_) => "saved settings",
            None => "default settings",
        };
        if self.app.profile_problem().is_none() {
            self.toast(format!("Loaded the {source} for {name}"), true);
        }
    }

    /// To do after other settings were loaded for the selected printer.
    pub(super) fn settings_loaded(&mut self) {
        if self.app.settings_source().is_none() {
            self.use_model_paper_width();
        }
        self.other_profile = self.app.other_identity_profile();
        self.report_profile_problem();
    }

    /// Use the settings that were saved for this printer under its other
    /// name, as unsaved changes.
    pub(super) fn use_other_profile(&mut self) {
        if let Some(profile) = self.other_profile.take() {
            self.app.use_profile(profile);
            self.clear_setting_edits();
        }
    }

    /// The built-in default is 80 mm paper. A printer model that is known to
    /// take another width starts with its own, so that images are not made
    /// wider than its paper. This is a default, not a change to save.
    fn use_model_paper_width(&mut self) {
        let width = self
            .app
            .selected_printer()
            .and_then(rongta_driver::models::identify_model)
            .map(|model| model.paper_width_mm);
        if let Some(width) = width {
            // A width that the setting does not offer keeps the default.
            let _ = self
                .app
                .settings
                .set("paper_width", SettingValue::Number(width));
        }
    }

    /// Dots across the paper of the selected printer.
    pub(super) fn width_dots(&self) -> u16 {
        printable_dots(self.app.selected_printer(), &self.app.settings)
    }

    /// Say in the banner when the saved settings could not be loaded whole.
    pub(super) fn report_profile_problem(&mut self) {
        let problem = self.app.profile_problem().and_then(|p| p.problem());
        if let Some(problem) = problem {
            self.report_error(problem);
        }
    }

    /// Save the settings of the selected printer (this program's INI only).
    /// Returns false when nothing was saved.
    pub(super) fn save_settings(&mut self) -> bool {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before saving.");
            return false;
        }
        let name = match self.app.require_printer() {
            Ok(printer) => self.printer_name(printer),
            Err(e) => {
                self.report_error(e);
                return false;
            }
        };
        let saved = match self.app.save_profile() {
            Ok(saved) => saved,
            Err(e) => {
                self.report_error(format!("Save failed: {e}"));
                return false;
            }
        };
        let mut message = format!("Settings saved for {name}.");
        if !saved.taken_over.is_empty() {
            let labels: Vec<&str> = saved
                .taken_over
                .iter()
                .map(|id| rongta_settings::def(id).map_or(*id, |def| def.label))
                .collect();
            message.push_str(&format!(
                " Another program had changed {} in the meantime, and those values were kept.",
                labels.join(", ")
            ));
        }
        if let Some(copy) = &saved.copy {
            message.push_str(&format!(" The earlier file is kept as {}.", copy.display()));
        }
        self.other_profile = None;
        self.report_success(message);
        true
    }

    /// Whether the INI file field holds a path.
    pub(super) fn has_ini_path(&self) -> bool {
        !typed_path(&self.ini_path).is_empty()
    }

    /// The full path of the INI file field.
    fn full_ini_path(&mut self) -> Option<PathBuf> {
        full_path(&self.ini_path, self.files_dir.as_deref())
            .map_err(|e| self.report_error(e))
            .ok()
    }

    pub(super) fn export_ini(&mut self) {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before exporting.");
            return;
        }
        if let Some(path) = self.full_ini_path() {
            self.write_export(&path, false);
        }
    }

    /// Write the settings to `path`. A file that exists is replaced only when
    /// the user said so. An elevated program writes with the rights that the
    /// user has in the folder, see [`user_files`].
    pub(super) fn write_export(&mut self, path: &Path, replace: bool) {
        // The write would create a missing folder, also one that is only a
        // typing error.
        let Some(folder) = path.parent().filter(|folder| folder.is_dir()) else {
            self.report_error(format!(
                "Nothing was exported, because the folder of {} does not exist.",
                path.display()
            ));
            return;
        };
        let text = if self.export_secrets {
            self.app.settings.to_ini()
        } else {
            self.app.settings.to_ini_without_secrets()
        };
        let mode = if replace {
            WriteMode::Atomic
        } else {
            WriteMode::New
        };
        let readers = Readers::with_secret(self.export_secrets);
        match user_files::write(folder, path, &text, mode, readers) {
            Ok(()) => self.report_success(format!("Exported the settings to {}.", path.display())),
            Err(e) if !replace && e.source.kind() == std::io::ErrorKind::AlreadyExists => {
                self.confirm = Some(Confirm::ReplaceExport(path.to_path_buf()));
            }
            Err(e) => self.report_error(format!("Nothing was exported: {}", String::from(e))),
        }
    }

    /// Read the INI file and show what it would change.
    pub(super) fn import_ini(&mut self) {
        let Some(path) = self.full_ini_path() else {
            return;
        };
        let text = match rongta_settings::ini::read_file(&path) {
            Ok(text) => text,
            Err(e) => {
                self.report_error(format!(
                    "Import failed: cannot read {}: {e}",
                    path.display()
                ));
                return;
            }
        };
        let loaded = PrinterSettings::load_ini(&text);
        if loaded.present.is_empty() {
            let mut reason = format!("Import failed: {} holds no usable setting.", path.display());
            if let Some(problem) = loaded.problems.first() {
                reason.push_str(&format!(" The first problem is in {problem}"));
            }
            self.report_error(reason);
            return;
        }
        // A file can hold only some settings, for example an export without
        // the Wi-Fi key. The others keep the value they have.
        let mut settings = self.app.settings.clone();
        for id in &loaded.present {
            if let Some(value) = loaded.settings.get(id) {
                // It was valid in the file, so it is valid here.
                let _ = settings.set(id, value.clone());
            }
        }
        let import = Import {
            changes: rongta_app::backup::diff(&self.app.settings, &settings),
            path,
            settings,
            problems: loaded.problems,
            notes: loaded.notes,
        };
        if !import.changes.is_empty() {
            self.confirm = Some(Confirm::Import(Box::new(import)));
            return;
        }
        let unchanged = format!(
            "{} holds no value that differs from the settings shown.",
            import.path.display()
        );
        if import.problems.is_empty() {
            self.toast(unchanged, true);
        } else {
            let count = counted(import.problems.len(), "line");
            self.log_import_messages(import);
            self.report_error(format!(
                "{unchanged} {count} of it could not be used. See Activity."
            ));
        }
    }

    fn log_import_messages(&mut self, import: Import) {
        let notes = import.notes.into_iter().map(LogEntry::info);
        let problems = import.problems.into_iter().map(LogEntry::error);
        self.app.log.extend(notes.chain(problems));
    }

    /// Show `settings` as changes that are not saved. They are the ones shown
    /// now with some other values, so a save treats them like typed changes:
    /// what another program changed in the file meanwhile stays.
    pub(super) fn fill_in_settings(&mut self, settings: PrinterSettings) {
        self.app.settings = settings;
        self.app.dirty = true;
        self.clear_setting_edits();
    }

    /// Use the settings of a file the user agreed to. They are not saved.
    pub(super) fn apply_import(&mut self, import: Import) {
        self.fill_in_settings(import.settings.clone());
        let count = import.notes.len();
        let mut message = format!(
            "Wrongta imported {} without saving the changes.",
            import.path.display()
        );
        if count > 0 {
            message.push_str(&format!(
                " The import skipped {} managed by the Windows queue.",
                counted(count, "setting")
            ));
        }
        self.log_import_messages(import);
        self.report_success(message);
    }
}

#[cfg(test)]
mod tests {
    use super::super::jobs::DeviceOp;
    use super::super::settings_page::Part;
    use super::super::testing::{demo_gui, draw_once, queue_gui, relist, sized};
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
        // Nothing changes until the user has seen what the file changes.
        let Some(Confirm::Import(import)) = gui.confirm.take() else {
            panic!("no question");
        };
        assert_eq!(gui.app.settings.get_u32("density"), 8);
        assert_eq!(import.changes.len(), 1);
        assert_eq!(import.changes[0].id, "density");
        gui.apply_import(*import);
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
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn a_partial_file_leaves_the_other_settings_alone() {
        let mut gui = demo_gui("partial_import");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        gui.edit_setting("network_ip", SettingValue::Text("192.0.2.7".into()))
            .unwrap();
        let path = gui.app.settings_dir.join("partial.ini");
        std::fs::write(&path, "[base]\ndensity=3\nnot_a_setting=1\n").unwrap();
        // "Copy as path" in Explorer adds quotes.
        gui.ini_path = format!(" \"{}\" ", path.display());
        gui.import_ini();
        let Some(Confirm::Import(import)) = gui.confirm.take() else {
            panic!("no question");
        };
        assert_eq!(import.path, path);
        assert_eq!(import.problems.len(), 1);
        gui.apply_import(*import);
        assert_eq!(gui.app.settings.get_u32("density"), 3);
        assert_eq!(
            gui.app.settings.get("network_ip"),
            Some(&SettingValue::Text("192.0.2.7".into()))
        );
        // The same file again changes nothing, and says so.
        gui.app.dirty = false;
        gui.import_ini();
        assert_eq!(gui.confirm, None);
        assert!(!gui.app.dirty);
        assert!(gui
            .app
            .last_error
            .as_ref()
            .is_some_and(|e| e.contains("no value that differs")));
        // A file without any setting is refused.
        std::fs::write(&path, "hello\n").unwrap();
        gui.import_ini();
        assert_eq!(gui.confirm, None);
        assert!(gui
            .app
            .last_error
            .as_ref()
            .is_some_and(|e| e.contains("holds no usable setting")));
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn an_export_replaces_a_file_only_after_a_question() {
        let mut gui = demo_gui("export_replace");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        let path = gui.app.settings_dir.join("shop.ini");
        // A name alone is a file in the user's folder, not in the folder the
        // program was started in.
        gui.files_dir = Some(gui.app.settings_dir.clone());
        gui.ini_path = "shop.ini".into();
        gui.export_ini();
        assert!(path.is_file());
        assert_eq!(gui.confirm, None);
        // The message names the whole path.
        let toast = gui.toast.take().unwrap();
        assert!(toast.message.contains(&path.display().to_string()));
        std::fs::write(&path, "preserved").unwrap();
        gui.export_ini();
        assert_eq!(gui.confirm, Some(Confirm::ReplaceExport(path.clone())));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "preserved");
        gui.write_export(&path, true);
        assert!(std::fs::read_to_string(&path).unwrap().contains("density"));
        // A typing error in the folder creates nothing.
        gui.ini_path = "no-such-folder/shop.ini".into();
        gui.export_ini();
        assert!(!gui.app.settings_dir.join("no-such-folder").exists());
        assert!(gui.app.last_error.is_some());
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn an_export_holds_the_wifi_key_only_when_it_is_asked_for() {
        let mut gui = demo_gui("export_secrets");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        gui.edit_setting("wifi_key", SettingValue::Text("espresso1".into()))
            .unwrap();
        for secrets in [false, true] {
            gui.export_secrets = secrets;
            let path = gui.app.settings_dir.join(format!("{secrets}.ini"));
            gui.ini_path = path.display().to_string();
            gui.export_ini();
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text.contains("espresso1"), secrets, "{text}");
            #[cfg(unix)]
            if secrets {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&path).unwrap().permissions().mode();
                assert_eq!(mode & 0o777, 0o600);
            }
        }
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    /// A Refresh that was running can take the printer away below a question
    /// about its settings.
    #[test]
    fn a_question_about_the_settings_ends_when_another_printer_is_selected() {
        let (mut gui, _) = queue_gui("question_moves", &[]);
        let printers = gui.app.printers.clone();
        let path = gui.app.settings_dir.join("shop.ini");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        std::fs::write(&path, "[base]\npaper_width=58\n").unwrap();
        gui.ini_path = path.display().to_string();
        gui.import_ini();
        assert!(matches!(gui.confirm, Some(Confirm::Import(_))));
        relist(&mut gui, printers.clone());
        assert!(gui.confirm.is_some(), "the same printer is still selected");
        relist(&mut gui, printers[1..].to_vec());
        assert_eq!(gui.confirm, None);
        assert_eq!(gui.app.settings.get_u32("paper_width"), 80);
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn a_damaged_profile_is_reported_when_it_is_loaded() {
        let mut gui = demo_gui("damaged_profile");
        let port = gui.app.printers[1].port_name.clone();
        let path = gui.app.settings_path(&port);
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        std::fs::write(&path, "[base]\ndensity=99\n").unwrap();
        gui.select_printer(1);
        let error = gui.app.last_error.take().expect("a message");
        assert!(error.contains(&path.display().to_string()), "{error}");
        // Saving keeps the damaged file as a copy and says where it is.
        gui.app.dirty = true;
        assert!(gui.save_settings());
        let message = &gui.toast.as_ref().unwrap().message;
        assert!(message.contains("The earlier file is kept as"), "{message}");
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn images_are_as_wide_as_the_model_can_print() {
        let mut gui = demo_gui("width_dots");
        for (model, paper, dots) in [
            (Some("RP80"), 80, 576),
            (Some("RP58"), 58, 384),
            // 180 dots per inch.
            (Some("RP807"), 80, 512),
            (Some("RP807"), 58, 344),
            (Some("RP76"), 76, 512),
            (Some("RP80"), 58, 384),
            (None, 80, 576),
        ] {
            gui.app.printers[0].model = model.map(str::to_string);
            gui.app
                .set_setting("paper_width", SettingValue::Number(paper))
                .unwrap();
            assert_eq!(gui.width_dots(), dots, "{model:?} with {paper} mm");
        }
    }

    /// With two printers of one serial number a printer is named after its
    /// USB port. Its settings can still be stored under the other name.
    #[test]
    fn settings_under_the_other_name_of_a_printer_are_offered() {
        let mut gui = demo_gui("other_name");
        let port = gui.app.printers[1].serial_id().unwrap().port_name();
        assert_ne!(port, gui.app.printers[1].port_name);
        let mut settings = PrinterSettings::default();
        settings.set("density", SettingValue::Number(3)).unwrap();
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        std::fs::write(gui.app.settings_path(&port), settings.to_ini()).unwrap();
        gui.select_printer(1);
        assert!(gui.other_profile.is_some());
        assert_eq!(gui.app.settings.get_u32("density"), 8);
        gui.use_other_profile();
        assert_eq!(gui.app.settings.get_u32("density"), 3);
        assert!(gui.app.has_unsaved_changes());
        gui.select_printer(0);
        assert!(gui.other_profile.is_none());
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn a_58_mm_printer_starts_with_its_own_paper_width() {
        let mut gui = demo_gui("model_width");
        gui.app.printers[1].model = Some("RP58".into());
        gui.select_printer(1);
        assert_eq!(gui.app.settings.get_u32("paper_width"), 58);
        assert!(!gui.app.has_unsaved_changes());
        gui.reset_settings();
        assert_eq!(gui.app.settings.get_u32("paper_width"), 58);
        gui.select_printer(0);
        assert_eq!(gui.app.settings.get_u32("paper_width"), 80);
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
        assert_eq!(toast.message, "Settings saved for RP80 DEMO0001.");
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
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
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
        // A group would be sent with the last valid address.
        let settings = gui.app.settings.clone();
        for op in [
            DeviceOp::Apply(settings.clone()),
            DeviceOp::ApplyGroup(settings, ConfigGroup::Ethernet),
        ] {
            gui.app.last_error = None;
            gui.start_device_op("Apply settings", op);
            assert!(gui.jobs.is_idle());
            assert!(gui.app.last_error.is_some());
        }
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
