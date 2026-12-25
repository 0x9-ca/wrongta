//! Judging a "Rongta Receipt" driver that is already installed.
//!
//! Windows removes a driver only when no queue uses it, and removing a queue
//! loses its name, sharing, permissions and settings. The installer therefore
//! never replaces a driver. It keeps every driver that works and tells the
//! others apart, because each needs different advice: another version of this
//! project, a changed registration, or a shared Windows file that somebody
//! else replaced (where removing the queues would not help at all).
//!
//! Everything here is pure. `install.rs` reads the registration and the files.

use crate::driver_files::{
    driver_differences, driver_file_names, Difference, DifferenceKind, DriverRegistration,
    FileKind, Version3State,
};
use crate::gpd::OEM_UI_DLL;
use crate::published::{is_early_gpd_name, published_since, PublishedGpd};

/// Whether an installed driver can stay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverState {
    /// The registration and files are the ones this version installs.
    Current,
    /// An intact driver of an earlier version: only its GPD is older. Queues
    /// work with it, so the installer keeps it.
    Older { since: &'static str },
    /// Anything else, with every difference found.
    Differs(Vec<Difference>),
}

/// Where an installed driver comes from, judged by its GPD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DriverOrigin {
    /// The GPD is missing, unreadable or registered under another name.
    Unknown,
    /// Wrongta 0.2.0 or 0.3.0, which gave the GPD another name. Windows 11
    /// 26H2 cannot create a queue with that GPD.
    Early,
    /// Exactly the GPD that this version of Wrongta was the first to install.
    Published { since: &'static str },
    /// A GPD that no version known to this program has installed.
    NotPublished,
}

/// The verdict on one installed driver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverReview {
    pub state: DriverState,
    pub origin: DriverOrigin,
    /// The driver includes the optional UI plug-in (`wrongta_ui.dll`).
    pub ui_plugin: bool,
    /// The plug-in is not the one in this package. Always false when the
    /// package's plug-in was not read.
    pub other_plugin_build: bool,
}

/// An installed "Rongta Receipt" driver and the queues that need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledDriver {
    pub name: String,
    pub review: DriverReview,
    /// Local queues with this driver, in the order Windows lists them.
    pub queues: Vec<String>,
}

/// Name and SHA-256 of the files this version generates for one driver.
#[derive(Debug, Clone, Copy)]
pub struct OwnFiles<'a> {
    pub gpd: (&'a str, [u8; 32]),
    pub ini: (&'a str, [u8; 32]),
    /// SHA-256 of the UI plug-in, when the caller has the file.
    pub plugin: Option<[u8; 32]>,
}

fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or(path)
}

/// Compare a registered driver with driver `name` of this version.
///
/// The UI plug-in is optional, so a driver with it and a driver without it
/// both count as intact. Its DLL differs in every build and is not compared
/// with the package, but like every other file it must pass the checks of
/// `state_of`, which reads one file of the version-3 folder. It verifies the
/// owner and permissions, and the signature of Microsoft's files.
pub fn review_driver(
    registered: &DriverRegistration,
    (name, environment, version3): (&str, &str, &str),
    own: &OwnFiles<'_>,
    published: &[PublishedGpd],
    mut state_of: impl FnMut(&str, FileKind) -> Result<Version3State, String>,
) -> DriverReview {
    let ui_plugin = registered.dependents.iter().any(|path| {
        [OEM_UI_DLL, own.ini.0]
            .iter()
            .any(|file| file_name(path).eq_ignore_ascii_case(file))
    });
    let names = driver_file_names(own.gpd.0, own.ini.0, ui_plugin);
    let states: Vec<_> = names
        .files
        .iter()
        .map(|(file, kind)| (file.clone(), state_of(file, *kind)))
        .collect();
    let mut expected = vec![
        (own.gpd.0.to_string(), own.gpd.1),
        (own.ini.0.to_string(), own.ini.1),
    ];
    expected.extend(own.plugin.map(|hash| (OEM_UI_DLL.to_string(), hash)));

    let gpd_hash = states.iter().find_map(|(file, state)| match state {
        Ok(Version3State::Present { sha256, .. }) if file == own.gpd.0 => Some(*sha256),
        _ => None,
    });
    let origin = if is_early_gpd_name(file_name(&registered.data), own.gpd.0) {
        DriverOrigin::Early
    } else {
        match gpd_hash {
            None => DriverOrigin::Unknown,
            Some(hash) => published_since(published, own.gpd.0, &hash)
                .map_or(DriverOrigin::NotPublished, |since| {
                    DriverOrigin::Published { since }
                }),
        }
    };

    let mut older = None;
    let mut other_plugin_build = false;
    let mut differences = driver_differences(
        registered,
        name,
        environment,
        version3,
        &names,
        &expected,
        &states,
    );
    differences.retain(|difference| {
        let DifferenceKind::OurFile {
            name: file,
            sha256: Some(_),
        } = &difference.kind
        else {
            return true;
        };
        if file == OEM_UI_DLL {
            other_plugin_build = own.plugin.is_some();
            return false;
        }
        match origin {
            DriverOrigin::Published { since } if file == own.gpd.0 => {
                older = Some(since);
                false
            }
            _ => true,
        }
    });
    let state = match older {
        _ if !differences.is_empty() => DriverState::Differs(differences),
        Some(since) => DriverState::Older { since },
        None => DriverState::Current,
    };
    DriverReview {
        state,
        origin,
        ui_plugin,
        other_plugin_build,
    }
}

impl DriverReview {
    /// A verdict for a registration that could not be compared.
    pub fn from_difference(difference: Difference) -> Self {
        DriverReview {
            state: DriverState::Differs(vec![difference]),
            origin: DriverOrigin::Unknown,
            ui_plugin: false,
            other_plugin_build: false,
        }
    }

    /// The installer keeps this driver and sets up queues with it.
    pub fn is_usable(&self) -> bool {
        !matches!(self.state, DriverState::Differs(_))
    }

    /// Every difference, none for a usable driver.
    pub fn differences(&self) -> &[Difference] {
        match &self.state {
            DriverState::Differs(differences) => differences,
            DriverState::Current | DriverState::Older { .. } => &[],
        }
    }

    /// The state in a few words, for a list.
    pub fn summary(&self) -> String {
        let mut text = match (&self.state, self.origin) {
            (DriverState::Current, _) => "matches this version".to_string(),
            (DriverState::Older { since }, _) => format!("older version (Wrongta {since}), usable"),
            (DriverState::Differs(_), DriverOrigin::Early) => {
                "from Wrongta 0.3.0 or earlier, must be replaced".to_string()
            }
            (DriverState::Differs(_), _) => "differs from this version".to_string(),
        };
        if self.ui_plugin {
            text.push_str(", with the UI plug-in");
        }
        text
    }

    /// What to tell the user about keeping driver `name`. Empty when it is
    /// what this version installs with the same options.
    pub fn keep_warnings(&self, name: &str, plugin_requested: bool) -> Vec<String> {
        let mut warnings = Vec::new();
        if let DriverState::Older { since } = self.state {
            warnings.push(format!(
                "Driver {name:?} is the one of an older version (Wrongta {since}). It is kept, \
                 because Windows replaces a driver only after all its queues are removed. The \
                 queues keep working. Changes to the driver since then are not active."
            ));
        }
        if self.ui_plugin && !plugin_requested {
            warnings.push(format!(
                "Driver {name:?} was installed with the UI plug-in and keeps it."
            ));
        }
        if !self.ui_plugin && plugin_requested {
            warnings.push(format!(
                "Driver {name:?} was installed without the UI plug-in and is kept, so the \
                 plug-in is not added. Windows can add it only after the driver and all queues \
                 that use it are removed."
            ));
        }
        if self.other_plugin_build && plugin_requested {
            warnings.push(format!(
                "Driver {name:?} keeps its {OEM_UI_DLL}, which is another build than the one in \
                 this package."
            ));
        }
        warnings
    }

    /// Only a new registration or a new file of ours helps. Windows allows
    /// both only after the driver, and so every queue with it, is removed.
    fn needs_replacement(&self) -> bool {
        self.differences().iter().any(|difference| {
            matches!(
                difference.kind,
                DifferenceKind::Registration | DifferenceKind::OurFile { .. }
            )
        })
    }

    /// Why the installer cannot use this driver, and the way out that really
    /// helps. `queues` are the queues that use it, if known. `repairs` tell how
    /// to repair the shared files among the differences (see
    /// [`unidrv_repair`]).
    pub fn refusal(&self, queues: Option<&[String]>, repairs: &[String]) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.origin == DriverOrigin::Early {
            // Its registration differs in nearly every field, which would only
            // hide the reason.
            parts.push(
                "Wrongta 0.3.0 or an earlier version installed this driver, and this version \
                 cannot use it."
                    .into(),
            );
        } else {
            parts.extend(self.differences().iter().map(|d| d.text.clone()));
        }
        parts.extend(repairs.iter().cloned());
        if self.needs_replacement() {
            if self.origin == DriverOrigin::NotPublished {
                parts.push(
                    "Its GPD belongs to no version of Wrongta that this program knows. If a \
                     newer version installed it, use the installer of that version instead."
                        .into(),
                );
            }
            parts.push(removal_advice(queues));
        } else {
            // An unread file may still need replacing, so only a complete check
            // can say that removing the driver would not help.
            let unverified = |d: &Difference| d.kind == DifferenceKind::Unverified;
            parts.push(if self.differences().iter().any(unverified) {
                "The check is not complete, so do not remove the queues or the driver yet. If \
                 another program had a file open, run install again."
                    .into()
            } else {
                "Do not remove the queues or the driver: that would not help.".into()
            });
        }
        parts.join(" ")
    }

    /// What to say about a driver that needs replacing while nothing needs the
    /// driver: no printer is connected and no queue uses it.
    pub fn unused_warning(&self, name: &str, repairs: &[String]) -> String {
        format!(
            "Driver {name:?} is left alone, because no queue uses it and no printer is \
             connected. A printer that needs it cannot be set up yet. {}",
            self.refusal(Some(&[]), repairs)
        )
    }
}

/// What to say about a `difference` found right after driver `name` was added.
/// It is no reason to undo the add, but the next run may refuse the driver.
pub fn after_add_warning(name: &str, difference: &Difference) -> String {
    let what = match difference.kind {
        DifferenceKind::Unverified => {
            "but the installer could not check it completely. The next installation may refuse it"
        }
        _ => "but the next installation will not accept it",
    };
    format!("Driver {name:?} was added, {what}: {}", difference.text)
}

fn removal_advice(queues: Option<&[String]>) -> String {
    const REMOVE: &str = "remove the driver in Print Management or run `printui /s /t2`";
    match queues {
        Some([]) => format!("No queue uses this driver, so {REMOVE}, then run install again."),
        _ => {
            let who = match queues {
                Some(names) => {
                    let names: Vec<String> = names.iter().map(|n| format!("{n:?}")).collect();
                    format!(" (now {})", names.join(", "))
                }
                None => String::new(),
            };
            format!(
                "Windows requires removal of all queues that use this driver{who} before the \
                 driver can be removed. Note their names, sharing options and settings before \
                 removing the queues. Then {REMOVE}. The next installation creates new queues \
                 for connected printers."
            )
        }
    }
}

/// How to put Microsoft's copy of the shared UniDrv file `name` back.
/// `source` is a verified copy of Microsoft's file. The installer does not do
/// this itself: the other drivers that use the file were not its work.
pub fn unidrv_repair(version3: &str, name: &str, source: Option<&str>) -> String {
    let which = format!(
        "Every UniDrv printer driver on this PC shares {name}, so another vendor's installer \
         probably replaced or deleted it."
    );
    match source {
        Some(source) => format!(
            "{which} To restore Microsoft's file, run these commands as administrator: `net stop \
             spooler`, `copy /y \"{source}\" \"{version3}\\{name}\"`, `net start spooler`. Then \
             run install again."
        ),
        None => format!(
            "{which} Restore Microsoft's {name} in {version3}, for example from another PC with \
             the same Windows version, and run install again."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver_files::{sha256, UNIDRV_FILES};

    const V3: &str = r"C:\Drivers\3";
    const NAME: &str = "Rongta Receipt 80mm";
    const ENVIRONMENT: &str = "Windows x64";
    const GPD: &str = "WRONGTA_80_203.GPD";
    const INI: &str = "WRONGTA_80_203.INI";

    /// Hash of a file with these contents.
    fn hash(contents: &str) -> [u8; 32] {
        sha256(contents.as_bytes())
    }

    /// A PC with one installed driver, and this version, which generates a GPD
    /// with the contents "new".
    struct Pc {
        registered: DriverRegistration,
        files: Vec<(String, Result<Version3State, String>)>,
    }

    impl Pc {
        fn new(gpd: &str, ui_plugin: bool) -> Self {
            let names = driver_file_names(GPD, INI, ui_plugin);
            let path = |file: &String| format!("{V3}\\{file}");
            Pc {
                registered: DriverRegistration {
                    version: 3,
                    name: NAME.into(),
                    environment: ENVIRONMENT.into(),
                    driver: path(&names.driver),
                    data: path(&names.data),
                    config: path(&names.config),
                    dependents: names.dependents.iter().map(path).collect(),
                    monitor: None,
                    datatype: Some("RAW".into()),
                    help: None,
                },
                files: names
                    .files
                    .iter()
                    .map(|(file, kind)| {
                        let contents = if file == GPD { gpd } else { file.as_str() };
                        let state = Version3State::Present {
                            microsoft: *kind == FileKind::MicrosoftUniDrv,
                            signer: None,
                            sha256: hash(contents),
                        };
                        (file.clone(), Ok(state))
                    })
                    .collect(),
            }
        }

        fn set(&mut self, file: &str, state: Result<Version3State, String>) {
            self.files.iter_mut().find(|(n, _)| n == file).unwrap().1 = state;
        }

        fn review(&self, plugin: Option<[u8; 32]>) -> DriverReview {
            let old = crate::driver_files::hex(&hash("old"));
            let table = [PublishedGpd {
                file_name: GPD,
                since: "0.4.0",
                sha256: Box::leak(old.into_boxed_str()),
            }];
            review_driver(
                &self.registered,
                (NAME, ENVIRONMENT, V3),
                &OwnFiles {
                    gpd: (GPD, hash("new")),
                    ini: (INI, hash(INI)),
                    plugin,
                },
                &table,
                |file, _| {
                    let found = self.files.iter().find(|(name, _)| name == file);
                    found.map_or(Ok(Version3State::Absent), |(_, state)| state.clone())
                },
            )
        }
    }

    #[test]
    fn this_versions_driver_is_kept_without_a_word() {
        let review = Pc::new("new", false).review(None);
        assert_eq!(review.state, DriverState::Current);
        assert!(review.is_usable() && review.differences().is_empty());
        assert!(review.keep_warnings(NAME, false).is_empty());
        assert_eq!(review.summary(), "matches this version");
    }

    #[test]
    fn a_published_older_driver_is_kept_and_named() {
        let review = Pc::new("old", false).review(None);
        assert_eq!(review.state, DriverState::Older { since: "0.4.0" });
        assert_eq!(review.origin, DriverOrigin::Published { since: "0.4.0" });
        assert!(review.is_usable());
        let warnings = review.keep_warnings(NAME, false);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("(Wrongta 0.4.0)"), "{warnings:?}");
        assert!(review.summary().contains("0.4.0"));
    }

    #[test]
    fn an_older_driver_must_be_intact_in_every_other_respect() {
        let changes: &[fn(&mut Pc)] = &[
            |pc| pc.registered.monitor = Some("Monitor".into()),
            |pc| pc.registered.datatype = Some("EMF".into()),
            |pc| pc.registered.data = r"C:\Other\WRONGTA_80_203.GPD".into(),
            |pc| pc.registered.dependents.push(r"C:\Drivers\3\x.dll".into()),
            |pc| pc.set("UNIDRV.DLL", Ok(Version3State::Absent)),
            |pc| pc.set("UNIRES.DLL", Err("denied".into())),
            |pc| pc.set(GPD, Err("writable by Users".into())),
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut pc = Pc::new("old", false);
            change(&mut pc);
            assert!(!pc.review(None).is_usable(), "change {index}");
        }
    }

    #[test]
    fn an_unknown_gpd_is_refused_and_may_be_newer() {
        let review = Pc::new("tampered", false).review(None);
        assert_eq!(review.origin, DriverOrigin::NotPublished);
        assert!(!review.is_usable());
        let queues = ["Bar".to_string(), "Kitchen".to_string()];
        let text = review.refusal(Some(&queues), &[]);
        assert!(
            text.contains("SHA-256 hash of WRONGTA_80_203.GPD differs"),
            "{text}"
        );
        assert!(text.contains("use the installer of that version"), "{text}");
        assert!(text.contains(r#"(now "Bar", "Kitchen")"#), "{text}");
        assert!(text.contains("printui /s /t2"), "{text}");
        // Nothing to lose when no queue uses it.
        let text = review.refusal(Some(&[]), &[]);
        assert!(text.contains("No queue uses this driver"), "{text}");
        assert!(!text.contains("Note their names"), "{text}");
    }

    #[test]
    fn drivers_of_0_3_0_and_earlier_are_named_without_a_list_of_details() {
        let mut pc = Pc::new("new", false);
        pc.registered.data = format!("{V3}\\RONGTA_80_203.GPD");
        pc.registered.monitor = Some("RongtaUSB Printer Monitor".into());
        pc.set(GPD, Ok(Version3State::Absent));
        let review = pc.review(None);
        assert_eq!(review.origin, DriverOrigin::Early);
        assert!(!review.is_usable());
        let text = review.refusal(None, &[]);
        assert!(
            text.starts_with("Wrongta 0.3.0 or an earlier version"),
            "{text}"
        );
        assert!(!text.contains("language monitor"), "{text}");
        assert!(
            text.contains("removal of all queues that use this driver before"),
            "{text}"
        );
        assert!(review.summary().contains("0.3.0"));
    }

    #[test]
    fn a_foreign_unidrv_file_is_no_reason_to_remove_queues() {
        for name in UNIDRV_FILES {
            let mut pc = Pc::new("new", false);
            pc.set(
                name,
                Ok(Version3State::Present {
                    microsoft: false,
                    signer: Some("Rongta Technology".into()),
                    sha256: [9; 32],
                }),
            );
            let review = pc.review(None);
            let kind = DifferenceKind::UniDrvFile { name: name.into() };
            assert_eq!(review.differences()[0].kind, kind);
            let repair = unidrv_repair(V3, name, Some(r"C:\Store\file"));
            let text = review.refusal(Some(&["Bar".into()]), &[repair]);
            assert!(text.contains("\"Rongta Technology\""), "{text}");
            assert!(text.contains("Do not remove the queues"), "{text}");
            assert!(!text.contains("printui"), "{text}");
            let copy = format!(r#"`copy /y "C:\Store\file" "{V3}\{name}"`"#);
            assert!(text.contains(&copy), "{text}");
        }
        assert!(unidrv_repair(V3, "UNIRES.DLL", None).contains("another PC"));
    }

    #[test]
    fn a_file_that_cannot_be_read_now_only_asks_for_another_try() {
        let mut pc = Pc::new("old", false);
        pc.set("UNIRES.DLL", Err("cannot check it (os error 32)".into()));
        let text = pc.review(None).refusal(None, &[]);
        assert!(text.contains("os error 32"), "{text}");
        assert!(text.contains("run install again"), "{text}");
        assert!(text.contains("driver yet"), "{text}");
        // Nobody knows yet whether removing the driver would help.
        assert!(!text.contains("would not help"), "{text}");
        assert!(!text.contains("printui"), "{text}");
    }

    #[test]
    fn a_failed_check_after_the_add_does_not_condemn_the_driver() {
        let text = |kind| after_add_warning(NAME, &Difference::new(kind, "Why."));
        let unread = text(DifferenceKind::Unverified);
        assert!(unread.contains("may refuse it: Why."), "{unread}");
        assert!(!unread.contains("will not"), "{unread}");
        let changed = text(DifferenceKind::Registration);
        assert!(changed.contains("will not accept it: Why."), "{changed}");
    }

    #[test]
    fn a_driver_with_the_ui_plugin_is_kept_by_a_plain_install() {
        let pc = Pc::new("new", true);
        let review = pc.review(None);
        assert_eq!(review.state, DriverState::Current);
        assert!(review.ui_plugin);
        let warnings = review.keep_warnings(NAME, false);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("keeps it"), "{warnings:?}");
        // The same build again, and the next release's build.
        assert!(pc
            .review(Some(hash(OEM_UI_DLL)))
            .keep_warnings(NAME, true)
            .is_empty());
        let next = pc.review(Some(hash("next build")));
        assert!(next.is_usable());
        let warnings = next.keep_warnings(NAME, true);
        assert!(warnings[0].contains("another build"), "{warnings:?}");
    }

    #[test]
    fn a_plain_driver_is_kept_when_the_ui_plugin_is_requested() {
        let review = Pc::new("new", false).review(Some(hash(OEM_UI_DLL)));
        assert_eq!(review.state, DriverState::Current);
        let warnings = review.keep_warnings(NAME, true);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("plug-in is not added"), "{warnings:?}");
    }

    #[test]
    fn the_ui_plugin_files_must_be_complete_and_trusted() {
        let changes: &[fn(&mut Pc)] = &[
            |pc| pc.set(OEM_UI_DLL, Err("writable by Users".into())),
            |pc| pc.set(OEM_UI_DLL, Ok(Version3State::Absent)),
            |pc| {
                pc.registered
                    .dependents
                    .retain(|p| !p.ends_with(OEM_UI_DLL))
            },
            |pc| {
                let state = Version3State::Present {
                    microsoft: false,
                    signer: None,
                    sha256: hash("[OEMFiles]\nOEMConfigFile1=evil.dll\n"),
                };
                pc.set(INI, Ok(state));
            },
        ];
        for (index, change) in changes.iter().enumerate() {
            let mut pc = Pc::new("new", true);
            change(&mut pc);
            assert!(!pc.review(None).is_usable(), "change {index}");
        }
    }

    #[test]
    fn a_driver_that_nothing_needs_is_only_a_warning() {
        let text = Pc::new("tampered", false)
            .review(None)
            .unused_warning(NAME, &[]);
        assert!(text.contains("no printer is connected"), "{text}");
        assert!(text.contains("No queue uses this driver"), "{text}");
    }
}
