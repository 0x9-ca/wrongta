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
}

/// The settings of `port`: its saved profile, else the default profile, else
/// the built-in defaults.
///
/// `printer` is the connected printer behind `port`. Version 0.2.0 named the
/// profile after the printer's USB instance, and only the printer tells
/// which one that is.
pub fn load(settings_dir: &Path, port: &str, printer: Option<&UsbPrinter>) -> PageValues {
    let (settings, warnings) = match rongta_app::load_port_profile(settings_dir, port, printer) {
        Some(profile) => (profile.settings, profile.warnings),
        None => rongta_app::port_settings_or_defaults(settings_dir, port),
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
    }
}

/// Store one setting of `port`; the rest of its profile is kept. See
/// [`rongta_app::save_port_setting`] for what is refused.
///
/// A profile that is found only through `printer` is first saved whole under
/// the current name, as the app does. A new file with just this setting
/// would hide all the others from the app.
pub fn save(
    settings_dir: &Path,
    port: &str,
    printer: Option<&UsbPrinter>,
    id: &str,
    text: &str,
) -> Result<(), String> {
    rongta_settings::parse_value(id, text)?;
    if let Some(printer) = printer.filter(|p| p.port_name == port) {
        let has_file = |printer| rongta_app::load_port_profile(settings_dir, port, printer);
        if has_file(None).is_none() && has_file(Some(printer)).is_some() {
            adopt_old_profile(settings_dir, printer)?;
        }
    }
    rongta_app::save_port_setting(settings_dir, port, id, text).map(drop)
}

/// Save the profile that `printer` has under an earlier name under its
/// current one. The old file stays.
fn adopt_old_profile(settings_dir: &Path, printer: &UsbPrinter) -> Result<(), String> {
    let mut app = App::new(settings_dir);
    app.printers = vec![printer.clone()];
    app.select(0);
    if let Some(first) = app.load_warnings.first() {
        return Err(format!(
            "the saved settings could not be read whole ({first}); open the Wrongta app to fix \
             them first"
        ));
    }
    app.save_settings()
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

        fn files(&self) -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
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
