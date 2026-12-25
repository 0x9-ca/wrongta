//! The settings profile behind the property page: the INI file in
//! `%APPDATA%\Wrongta` that the GUI and the tool use for the same printer.

use std::collections::BTreeMap;
use std::path::{Path, MAIN_SEPARATOR};

use rongta_app::App;
use rongta_usb::UsbPrinter;

/// What the page shows of a profile.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageValues {
    /// Canonical text by setting id, without secret settings.
    pub values: BTreeMap<String, String>,
    /// Why some values are defaults instead of what is stored, with file
    /// names in place of whole paths. The page must not change such a
    /// profile, because that would drop what was not read.
    pub warnings: Vec<String>,
    /// The file with settings that were saved for the printer under its other
    /// name, when it has none under this one. They can belong to another
    /// printer with the same serial number, so the page shows defaults.
    pub other_name: Option<String>,
}

/// The settings of `port`: its saved profile, else the default profile, else
/// the built-in defaults.
///
/// `printer` is the connected printer behind `port`. Version 0.2.0 named the
/// profile after the printer's USB instance, and only the printer tells
/// which one that is.
pub fn load(settings_dir: &Path, port: &str, printer: Option<&UsbPrinter>) -> PageValues {
    let mut other_name = None;
    let (settings, warnings) = match rongta_app::load_port_profile(settings_dir, port, printer) {
        Some(profile) => (profile.settings, profile.warnings),
        None => {
            other_name = printer.and_then(|printer| under_other_name(settings_dir, printer));
            rongta_app::port_settings_or_defaults(settings_dir, port)
        }
    };
    let folder = format!("{}{MAIN_SEPARATOR}", settings_dir.display());
    PageValues {
        values: rongta_settings::SETTING_DEFS
            .iter()
            .filter(|def| !def.is_secret())
            .filter_map(|def| {
                let value = settings.get(def.id)?;
                Some((def.id.to_string(), rongta_monreg::setting_text(value)))
            })
            .collect(),
        warnings: warnings
            .into_iter()
            .map(|warning| warning.replace(&folder, ""))
            .collect(),
        other_name,
    }
}

/// The name of the file that the app finds for [`PageValues::other_name`].
fn under_other_name(settings_dir: &Path, printer: &UsbPrinter) -> Option<String> {
    let mut app = App::new(settings_dir);
    app.printers.push(printer.clone());
    app.select(0);
    let file = app.other_identity_profile()?.path;
    Some(file.file_name()?.to_string_lossy().into_owned())
}

/// Store one setting of `port`; the rest of its profile is kept, also of one
/// that [`load`] finds only through `printer`. See
/// [`rongta_app::save_port_setting`] for what is refused.
pub fn save(
    settings_dir: &Path,
    port: &str,
    printer: Option<&UsbPrinter>,
    id: &str,
    text: &str,
) -> Result<(), String> {
    rongta_app::save_port_setting(settings_dir, port, printer, id, text).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::Ieee1284Id;
    use std::path::PathBuf;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let name = format!("wrongta-ui-{tag}-{}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }

        /// The profiles, without the file whose lock orders the saves.
        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|name| name != ".lock")
                .collect();
            names.sort();
            names
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn printer() -> UsbPrinter {
        let id = Ieee1284Id::parse("MFG:RONGTA;MDL:RP332;SN:NEW1;");
        let instance = "5&2a5d1e1&0&2".to_string();
        UsbPrinter::new("path".into(), instance, 0x0FE6, 0x811E, Some(&id))
    }

    const OLD_FILE: &str = "RongtaUSB_PORT_ID-5_2a5d1e1_0_2.ini";

    #[test]
    fn a_profile_with_the_old_name_is_shown_and_kept_whole() {
        let dir = Dir::new("old-name");
        let printer = printer();
        let port = &printer.port_name;
        assert_eq!(port, "RongtaUSB PORT:SN-NEW1");
        // Write the old profile as the app does, then give it its old name.
        save(&dir.0, port, None, "wifi_ssid", "shop").unwrap();
        save(&dir.0, port, None, "serial_baud", "9600").unwrap();
        let new_file = dir.files().remove(0);
        std::fs::rename(dir.0.join(&new_file), dir.0.join(OLD_FILE)).unwrap();

        let page = load(&dir.0, port, Some(&printer));
        assert_eq!(page.values["wifi_ssid"], "shop");
        assert_eq!(page.values["serial_baud"], "9600");
        assert!(page.warnings.is_empty(), "{page:?}");
        assert_eq!(dir.files(), [OLD_FILE], "showing a page writes nothing");

        // A value that is refused writes nothing either.
        assert!(save(&dir.0, port, Some(&printer), "serial_parity", "7").is_err());
        assert_eq!(dir.files(), [OLD_FILE]);

        save(&dir.0, port, Some(&printer), "serial_parity", "Even").unwrap();
        assert_eq!(dir.files(), [OLD_FILE.to_string(), new_file]);
        // The new file alone, as the app reads it, has all three values.
        let page = load(&dir.0, port, None);
        assert_eq!(page.values["wifi_ssid"], "shop");
        assert_eq!(page.values["serial_baud"], "9600");
        assert_eq!(page.values["serial_parity"], "2");

        // From now on the new file counts.
        save(&dir.0, port, Some(&printer), "serial_baud", "19200").unwrap();
        let page = load(&dir.0, port, Some(&printer));
        assert_eq!(page.values["serial_baud"], "19200");
        assert_eq!(page.values["wifi_ssid"], "shop");
    }

    #[test]
    fn settings_under_another_name_are_mentioned_until_there_are_new_ones() {
        let dir = Dir::new("other-name");
        // As the page finds it while another printer has the same number.
        let alone = printer();
        let mut twin = printer();
        twin.serial_conflict = true;
        twin.id = twin.instance_id();
        twin.port_name = twin.id.port_name();
        assert_eq!(load(&dir.0, &twin.port_name, Some(&twin)).other_name, None);
        save(&dir.0, &alone.port_name, Some(&alone), "serial_baud", "9600").unwrap();
        assert_eq!(load(&dir.0, &alone.port_name, Some(&alone)).other_name, None);

        let page = load(&dir.0, &twin.port_name, Some(&twin));
        assert_eq!(page.other_name.as_deref(), Some("RongtaUSB_PORT_SN-NEW1.ini"));
        assert_ne!(page.values["serial_baud"], "9600", "they are not used");
        assert!(page.warnings.is_empty(), "{page:?}");
        // Without the printer nobody knows its other name.
        assert_eq!(load(&dir.0, &twin.port_name, None).other_name, None);

        save(&dir.0, &twin.port_name, Some(&twin), "serial_parity", "Even").unwrap();
        assert_eq!(load(&dir.0, &twin.port_name, Some(&twin)).other_name, None);
    }

    #[test]
    fn a_damaged_profile_is_reported_and_not_replaced() {
        let dir = Dir::new("damaged");
        let printer = printer();
        let port = &printer.port_name;
        save(&dir.0, port, None, "serial_baud", "9600").unwrap();
        let new_file = dir.files().remove(0);
        let text = std::fs::read_to_string(dir.0.join(&new_file)).unwrap();
        let damaged = text.replace("9600", "9601");
        assert_ne!(damaged, text);
        for (file, printer) in [(new_file.as_str(), None), (OLD_FILE, Some(&printer))] {
            std::fs::remove_file(dir.0.join(&new_file)).ok();
            std::fs::write(dir.0.join(file), &damaged).unwrap();
            let page = load(&dir.0, port, printer);
            let folder = dir.0.display().to_string();
            assert!(page.warnings[0].contains(file), "{page:?}");
            assert!(!page.warnings[0].contains(&folder), "{page:?}");
            assert!(save(&dir.0, port, printer, "serial_parity", "Even").is_err());
            assert_eq!(dir.files(), [file]);
            assert_eq!(std::fs::read_to_string(dir.0.join(file)).unwrap(), damaged);
        }
    }

    #[test]
    fn without_a_profile_the_defaults_are_shown() {
        let dir = Dir::new("defaults");
        let printer = printer();
        let page = load(&dir.0, &printer.port_name, Some(&printer));
        let baud = rongta_settings::def("serial_baud").unwrap();
        assert_eq!(page.values["serial_baud"], baud.default);
        assert!(
            !page.values.contains_key("wifi_key"),
            "a secret is never shown"
        );
        assert_eq!(dir.files(), Vec::<String>::new());
    }
}
