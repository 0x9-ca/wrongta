//! Installation removes `HKLM\SOFTWARE\wrongta\Ports`, the store that
//! development builds after v0.3.0 used for port records.
//!
//! The removal logic is platform independent so host tests can run it
//! against an in-memory store ([`PortsStore`]). The Windows store is
//! `registry::RegistryPortsStore`.
//!
//! Rules:
//! * only the `Ports` sub key of the store root is deleted, never the root
//!   (the USB ID opt-in list and `ToolPath` stay);
//! * an absent `Ports` key is a no-op;
//! * a `Ports` key that is, or holds, a registry link is refused and left
//!   alone, so the removal never reaches outside it;
//! * after the delete the key is read back and must be gone;
//! * the record names removed are returned for the install log, made safe
//!   to print (secret values are never read, so they cannot be logged).

use std::fmt;
use std::io;

/// Deepest key level below `Ports` that earlier versions wrote:
/// `Ports\<record>\Settings`. Anything deeper is not ours and is refused.
pub const MAX_PORTS_DEPTH: usize = 2;

/// Most keys a `Ports` tree of ours can hold: refuse anything bigger.
pub const MAX_PORTS_KEYS: usize = 4096;

/// What the removal needs from the store. Every method acts on the
/// `Ports` sub key of the trusted store root only.
pub trait PortsStore {
    /// The `Ports` tree without following links: `None` when the key is
    /// absent, else every key below it as a path of names (`["rec"]`,
    /// `["rec", "Settings"]`), and whether each is a registry link. An
    /// error when the tree cannot be read whole.
    fn ports_tree(&mut self) -> io::Result<Option<Vec<TreeEntry>>>;
    /// True when `Ports` itself is a registry link (checked without
    /// following it).
    fn ports_is_link(&mut self) -> io::Result<bool>;
    /// Delete `Ports` with all its sub keys and values.
    fn delete_ports(&mut self) -> io::Result<()>;
    /// True when `Ports` exists (read back after the delete).
    fn ports_exists(&mut self) -> io::Result<bool>;
}

/// One key below `Ports`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: Vec<String>,
    pub is_link: bool,
}

/// Result of [`remove_legacy_ports`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Removal {
    /// There was no `Ports` key: nothing was done.
    Absent,
    /// `Ports` was deleted and read back as gone. The names of its records
    /// (direct sub keys), printable.
    Removed(Vec<String>),
}

/// Why the store was left alone or not removed.
#[derive(Debug)]
pub enum RemovalError {
    /// `Ports` is a link, or holds one: refused, nothing deleted.
    Link(String),
    /// The tree is deeper or bigger than anything earlier versions wrote:
    /// refused, nothing deleted.
    Unexpected(String),
    /// Reading, deleting or reading back failed.
    Io(String, io::Error),
    /// The delete reported success but `Ports` is still there.
    StillPresent,
}

impl fmt::Display for RemovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RemovalError::Link(what) => {
                write!(f, "{what} is a registry link; the old store was left alone")
            }
            RemovalError::Unexpected(what) => {
                write!(f, "{what}; the old store was left alone")
            }
            RemovalError::Io(step, e) => write!(f, "{step}: {e}"),
            RemovalError::StillPresent => {
                write!(f, "the old store is still there after it was deleted")
            }
        }
    }
}

/// A registry name made safe for a log line: characters that would change
/// how the line is shown escaped, at most 80 characters.
pub fn printable_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().take(80) {
        if rongta_usb::identity::is_hidden_char(c) {
            out.push_str(&format!("\\u{{{:04x}}}", c as u32));
        } else {
            out.push(c);
        }
    }
    if name.chars().count() > 80 {
        out.push_str("...");
    }
    out
}

/// Remove the old store's `Ports` key (see the module rules).
pub fn remove_legacy_ports(store: &mut impl PortsStore) -> Result<Removal, RemovalError> {
    let tree = store
        .ports_tree()
        .map_err(|e| RemovalError::Io("cannot read the old store".into(), e))?;
    let Some(tree) = tree else {
        return Ok(Removal::Absent);
    };
    if store
        .ports_is_link()
        .map_err(|e| RemovalError::Io("cannot check the old store".into(), e))?
    {
        return Err(RemovalError::Link("Ports".into()));
    }
    if tree.len() > MAX_PORTS_KEYS {
        return Err(RemovalError::Unexpected(format!(
            "Ports holds {} keys, more than earlier versions wrote",
            tree.len()
        )));
    }
    for entry in &tree {
        let shown = entry
            .path
            .iter()
            .map(|n| printable_name(n))
            .collect::<Vec<_>>()
            .join("\\");
        if entry.is_link {
            return Err(RemovalError::Link(format!("Ports\\{shown}")));
        }
        if entry.path.is_empty() || entry.path.len() > MAX_PORTS_DEPTH {
            return Err(RemovalError::Unexpected(format!(
                "Ports\\{shown} is deeper than anything earlier versions wrote"
            )));
        }
    }
    let records: Vec<String> = tree
        .iter()
        .filter(|e| e.path.len() == 1)
        .map(|e| printable_name(&e.path[0]))
        .collect();
    store
        .delete_ports()
        .map_err(|e| RemovalError::Io("cannot delete the old store".into(), e))?;
    match store.ports_exists() {
        Ok(false) => Ok(Removal::Removed(records)),
        Ok(true) => Err(RemovalError::StillPresent),
        Err(e) => Err(RemovalError::Io(
            "cannot check that the old store is gone".into(),
            e,
        )),
    }
}

/// The install log lines for [`remove_legacy_ports`]: none when the store
/// was absent, one naming the removed records, or one with the reason it
/// stayed. A failure never fails the install: nothing uses the store.
pub fn install_messages(outcome: Result<Removal, RemovalError>) -> Vec<String> {
    let key = format!(r"HKLM\{}\Ports", crate::STORE_KEY);
    match outcome {
        Ok(Removal::Absent) => Vec::new(),
        Ok(Removal::Removed(records)) => vec![format!(
            "The installer removed the settings store from a development build at {key} \
             ({} record(s){}).",
            records.len(),
            if records.is_empty() {
                String::new()
            } else {
                format!(": {}", records.join(", "))
            }
        )],
        Err(e) => vec![format!(
            "The installer could not remove the settings store from a development build at {key}: {e}. \
             Installation continued because Wrongta no longer uses this store."
        )],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// An in-memory store root: its own values and the `Ports` tree (key
    /// path -> values), plus links and injected failures.
    #[derive(Default)]
    struct FakeStore {
        root_values: BTreeMap<String, String>,
        /// `None`: no Ports key. Keys are paths below Ports ("" = Ports).
        ports: Option<BTreeMap<String, BTreeMap<String, String>>>,
        links: Vec<String>,
        fail_delete: bool,
        delete_is_silent_noop: bool,
        deletes: usize,
    }

    impl FakeStore {
        fn two_printer_store() -> Self {
            let mut ports = BTreeMap::new();
            ports.insert(String::new(), BTreeMap::new());
            for (rec, usb) in [
                ("RongtaUSB PORT:ID-gd100000000000001", "USB001"),
                ("RongtaUSB PORT:ID-gd1000000000a0002", "USB003"),
            ] {
                ports.insert(
                    rec.to_string(),
                    BTreeMap::from([("UsbPort".to_string(), usb.to_string())]),
                );
                ports.insert(
                    format!("{rec}\\Settings"),
                    BTreeMap::from([("density".to_string(), "8".to_string())]),
                );
            }
            // An old version's plaintext Wi-Fi key.
            ports
                .get_mut("RongtaUSB PORT:ID-gd100000000000001\\Settings")
                .unwrap()
                .insert("wifi_key".into(), "hunter2-plaintext".into());
            FakeStore {
                root_values: BTreeMap::from([
                    ("IncludeUsbIds".to_string(), "0FE6:811E".to_string()),
                    (
                        "ToolPath".to_string(),
                        r"C:\Program Files\Wrongta\wrongta-gui.exe".to_string(),
                    ),
                ]),
                ports: Some(ports),
                ..Default::default()
            }
        }
    }

    impl PortsStore for FakeStore {
        fn ports_tree(&mut self) -> io::Result<Option<Vec<TreeEntry>>> {
            Ok(self.ports.as_ref().map(|ports| {
                ports
                    .keys()
                    .filter(|k| !k.is_empty())
                    .map(|k| TreeEntry {
                        path: k.split('\\').map(str::to_string).collect(),
                        is_link: self.links.contains(k),
                    })
                    .collect()
            }))
        }
        fn ports_is_link(&mut self) -> io::Result<bool> {
            Ok(self.links.iter().any(|l| l.is_empty()))
        }
        fn delete_ports(&mut self) -> io::Result<()> {
            self.deletes += 1;
            if self.fail_delete {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            if !self.delete_is_silent_noop {
                self.ports = None;
            }
            Ok(())
        }
        fn ports_exists(&mut self) -> io::Result<bool> {
            Ok(self.ports.is_some())
        }
    }

    #[test]
    fn records_with_a_plaintext_secret_are_removed_and_the_root_stays() {
        let mut store = FakeStore::two_printer_store();
        let root_before = store.root_values.clone();
        let outcome = remove_legacy_ports(&mut store).unwrap();
        assert_eq!(
            outcome,
            Removal::Removed(vec![
                "RongtaUSB PORT:ID-gd100000000000001".into(),
                "RongtaUSB PORT:ID-gd1000000000a0002".into(),
            ])
        );
        assert!(store.ports.is_none());
        // The parent's values (opt-in list, ToolPath) are untouched.
        assert_eq!(store.root_values, root_before);
        // The log names records only, never a value.
        let Removal::Removed(names) = outcome else { unreachable!() };
        assert!(names.iter().all(|n| !n.contains("hunter2")));
    }

    #[test]
    fn an_absent_store_is_a_no_op() {
        let mut store = FakeStore::two_printer_store();
        store.ports = None;
        let root_before = store.root_values.clone();
        assert_eq!(remove_legacy_ports(&mut store).unwrap(), Removal::Absent);
        assert_eq!(store.deletes, 0);
        assert_eq!(store.root_values, root_before);
    }

    #[test]
    fn links_are_refused_and_nothing_is_deleted() {
        for link in ["", "RongtaUSB PORT:ID-gd100000000000001", "RongtaUSB PORT:ID-gd1000000000a0002\\Settings"] {
            let mut store = FakeStore::two_printer_store();
            store.links.push(link.to_string());
            let err = remove_legacy_ports(&mut store).unwrap_err();
            assert!(matches!(err, RemovalError::Link(_)), "{link}: {err}");
            assert_eq!(store.deletes, 0, "{link}");
            assert!(store.ports.is_some());
        }
    }

    #[test]
    fn a_tree_deeper_than_ours_is_refused() {
        let mut store = FakeStore::two_printer_store();
        store
            .ports
            .as_mut()
            .unwrap()
            .insert("RongtaUSB PORT:ID-gd100000000000001\\Settings\\x".into(), BTreeMap::new());
        let err = remove_legacy_ports(&mut store).unwrap_err();
        assert!(matches!(err, RemovalError::Unexpected(_)), "{err}");
        assert_eq!(store.deletes, 0);
    }

    #[test]
    fn a_failed_delete_is_reported() {
        let mut store = FakeStore::two_printer_store();
        store.fail_delete = true;
        let err = remove_legacy_ports(&mut store).unwrap_err();
        assert!(matches!(err, RemovalError::Io(_, _)), "{err}");
        assert!(err.to_string().starts_with("cannot delete the old store"), "{err}");
        assert!(store.ports.is_some());

        let mut store = FakeStore::two_printer_store();
        store.delete_is_silent_noop = true;
        let err = remove_legacy_ports(&mut store).unwrap_err();
        assert!(matches!(err, RemovalError::StillPresent), "{err}");
    }

    #[test]
    fn the_install_log_names_what_happened() {
        assert!(install_messages(Ok(Removal::Absent)).is_empty());
        let removed = install_messages(Ok(Removal::Removed(vec!["A".into(), "B".into()])));
        let key = r"HKLM\SOFTWARE\wrongta\Ports";
        assert_eq!(
            removed,
            vec![format!(
                "The installer removed the settings store from a development build at {key} \
                 (2 record(s): A, B)."
            )]
        );
        let failed = install_messages(Err(RemovalError::Io(
            "cannot delete the old store".into(),
            io::Error::from(io::ErrorKind::PermissionDenied),
        )));
        assert_eq!(failed.len(), 1);
        let prefix = format!(
            "The installer could not remove the settings store from a development build at {key}: \
             cannot delete the old store"
        );
        assert!(failed[0].starts_with(&prefix), "{}", failed[0]);
        assert!(failed[0].ends_with("Wrongta no longer uses this store."), "{}", failed[0]);
    }

    #[test]
    fn names_are_printable() {
        assert_eq!(printable_name("a\u{1b}[2Jb"), "a\\u{001b}[2Jb");
        // Characters that reorder or split the line, or cannot be seen.
        assert_eq!(
            printable_name("a\u{202E}b\u{2028}c\u{200B}d\u{FEFF}"),
            "a\\u{202e}b\\u{2028}c\\u{200b}d\\u{feff}"
        );
        let long = "x".repeat(200);
        assert_eq!(printable_name(&long), format!("{}...", "x".repeat(80)));
    }
}
