//! Installation deletes the Wi-Fi keys that versions before v0.3.0 could
//! store in plain text in `Ports\<record>\Settings` below
//! [`crate::MONITOR_KEY`], where every user of the PC can read them.
//!
//! The logic is platform independent so host tests can run it against an
//! in-memory store ([`MonitorStore`]). The Windows store is in `registry`.
//!
//! Rules:
//! * only the values of secret settings are deleted, because the vendor's
//!   driver uses the same monitor name and may own everything else there;
//! * a registry link is refused at every level and never followed;
//! * only the presence of a value is queried, so its content cannot reach a
//!   message or a log;
//! * a deleted value is queried again and must be gone;
//! * a failure on one record leaves the other records to be cleaned.

use std::io;

/// Access to the records of the old monitor's store.
pub trait MonitorStore {
    /// An open `Settings` key.
    type Key;

    /// The record names below `Ports`, or `None` when the store is absent.
    fn records(&self) -> io::Result<Option<Vec<Vec<u16>>>>;
    /// The `Settings` key of a record, or `None` when it is absent.
    fn settings(&self, record: &[u16], write: bool) -> io::Result<Option<Self::Key>>;
    /// Whether the key holds the value `id`, without reading its content.
    fn exists(&self, key: &Self::Key, id: &str) -> io::Result<bool>;
    /// Delete the value `id`.
    fn delete(&mut self, key: &Self::Key, id: &str) -> io::Result<()>;
}

/// Result of [`scan`].
#[derive(Debug, Default)]
pub struct Report {
    /// The old monitor's store does not exist.
    pub absent: bool,
    /// Records that hold a secret or, during installation, were cleaned.
    pub records: usize,
    /// Records that could not be checked or cleaned.
    pub failed: usize,
    /// The error of the first failed record.
    pub first_error: Option<io::Error>,
}

/// Whether `record` holds a secret. With `remove`, the secret is deleted.
fn inspect_record(store: &mut impl MonitorStore, record: &[u16], remove: bool) -> io::Result<bool> {
    let Some(settings) = store.settings(record, false)? else {
        return Ok(false);
    };
    let mut found = false;
    for def in rongta_settings::SETTING_DEFS
        .iter()
        .filter(|d| d.is_secret())
    {
        if !store.exists(&settings, def.id)? {
            continue;
        }
        if remove {
            let Some(key) = store.settings(record, true)? else {
                continue;
            };
            store.delete(&key, def.id)?;
            if store.exists(&key, def.id)? {
                return Err(io::Error::other(
                    "The secret setting remains after deletion.",
                ));
            }
        }
        found = true;
    }
    Ok(found)
}

/// Check every record and, with `remove`, delete the secrets it holds.
pub fn scan(store: &mut impl MonitorStore, remove: bool) -> io::Result<Report> {
    let mut report = Report::default();
    let Some(records) = store.records()? else {
        report.absent = true;
        return Ok(report);
    };
    for record in records {
        match inspect_record(store, &record, remove) {
            Ok(true) => report.records += 1,
            Ok(false) => {}
            Err(e) => {
                report.failed += 1;
                report.first_error.get_or_insert(e);
            }
        }
    }
    Ok(report)
}

fn records(n: usize) -> String {
    format!("{n} record{}", if n == 1 { "" } else { "s" })
}

/// The install log lines for the cleanup. A failure is reported and never
/// stops the installation.
pub fn install_messages(result: io::Result<Report>) -> Vec<String> {
    let mut lines = Vec::new();
    let failure = match result {
        Ok(report) => {
            if report.records > 0 {
                lines.push(format!(
                    "Deleted the plain-text Wi-Fi key that an earlier version stored in {} of the \
                     old port monitor's registry key.",
                    records(report.records)
                ));
            }
            report
                .first_error
                .map(|e| (format!("for {}", records(report.failed)), e))
        }
        Err(e) => Some(("for the monitor store".into(), e)),
    };
    if let Some((scope, e)) = failure {
        let error = e.to_string().replace(['\r', '\n'], " ");
        let reason = error.trim_end_matches('.');
        lines.push(format!(
            "The cleanup of old plain-text Wi-Fi keys failed {scope} ({reason}). Delete any \
             remaining wifi_key value below HKLM\\{}\\Ports by hand, because every user of this \
             PC can read it.",
            crate::MONITOR_KEY
        ));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const SECRET: &str = "test-plaintext";

    #[derive(Default)]
    struct Store {
        absent: bool,
        values: Vec<Option<BTreeMap<&'static str, &'static str>>>,
        link: Option<usize>,
        denied: Option<usize>,
        silent: Option<usize>,
    }

    impl Store {
        fn new(count: usize) -> Self {
            let values =
                BTreeMap::from([("density", "8"), ("vendor", "keep"), ("wifi_key", SECRET)]);
            Self {
                values: vec![Some(values); count],
                ..Self::default()
            }
        }
    }

    impl MonitorStore for Store {
        type Key = (usize, bool);

        fn records(&self) -> io::Result<Option<Vec<Vec<u16>>>> {
            Ok((!self.absent).then(|| (0..self.values.len()).map(|i| vec![i as u16]).collect()))
        }

        fn settings(&self, record: &[u16], write: bool) -> io::Result<Option<Self::Key>> {
            let i = usize::from(record[0]);
            if self.link == Some(i) {
                return Err(io::Error::other("The key is a registry link."));
            }
            if write && self.denied == Some(i) {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(self.values[i].as_ref().map(|_| (i, write)))
        }

        fn exists(&self, key: &Self::Key, id: &str) -> io::Result<bool> {
            Ok(self.values[key.0].as_ref().unwrap().contains_key(id))
        }

        fn delete(&mut self, key: &Self::Key, id: &str) -> io::Result<()> {
            assert!(key.1);
            if self.silent != Some(key.0) {
                self.values[key.0].as_mut().unwrap().remove(id);
            }
            Ok(())
        }
    }

    #[test]
    fn only_the_secret_is_removed() {
        let mut store = Store::new(2);
        store.values[1].as_mut().unwrap().remove("wifi_key");
        store.denied = Some(1);
        let expected = vec![store.values[1].clone(); 2];
        let before = store.values.clone();
        assert_eq!(scan(&mut store, false).unwrap().records, 1);
        assert_eq!(store.values, before);
        let lines = install_messages(scan(&mut store, true));
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("Wi-Fi key") && lines[0].contains("1 record of"), "{}", lines[0]);
        assert_eq!(store.values, expected);
        assert!(install_messages(scan(&mut store, true)).is_empty());
    }

    #[test]
    fn missing_store_settings_and_values_are_normal() {
        let mut store = Store::new(1);
        store.absent = true;
        assert!(scan(&mut store, false).unwrap().absent);
        assert!(install_messages(scan(&mut store, true)).is_empty());
        store.absent = false;
        store.values = vec![None, Some(BTreeMap::new())];
        assert!(install_messages(scan(&mut store, true)).is_empty());
    }

    #[test]
    fn failures_leave_other_records_and_messages_safe() {
        let mut store = Store::new(5);
        store.link = Some(0);
        store.denied = Some(2);
        store.silent = Some(3);
        let lines = install_messages(scan(&mut store, true));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("2 records"));
        assert!(lines[1].contains("3 records"));
        assert!(lines[1].contains("registry link"));
        assert!(lines[1].contains("wifi_key"));
        assert!(!lines.join(" ").contains(SECRET));
        for (i, values) in store.values.iter().enumerate() {
            assert_eq!(
                values.as_ref().unwrap().contains_key("wifi_key"),
                matches!(i, 0 | 2 | 3)
            );
        }
    }
}
