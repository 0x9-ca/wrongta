//! How the printer driver's files are handed to the spooler: the options,
//! which files a driver variant registers, and the platform-independent
//! decisions about files that already hold a name in the spooler's shared
//! driver directory. The Windows side lives in `install.rs`; everything here
//! is pure and tested on every host.
//!
//! Rules (see `install.rs` for how they are enforced):
//!
//! * A file registered with the spooler is either ours (a unique `WRONGTA_`
//!   name, written by the installer and hash-checked right before the call)
//!   or Microsoft's UniDrv, verified as signed by Microsoft at the exact path
//!   the spooler reads. A copy of another vendor under a UniDrv name is never
//!   passed by its bare name.
//! * The installer never overwrites, moves or deletes a file it did not write
//!   itself.

use crate::gpd::OEM_UI_DLL;
use crate::published::{published_since, PUBLISHED_GPDS};

/// Every driver variant depends on these inbox Microsoft UniDrv files from
/// `ntprint.inf`. The generated GPD includes the standard names from
/// `STDNAMES.GPD`. Without `*Include: "StdNames.gpd"`, Windows cannot build
/// the queue's PrintCapabilities, so PTGetPrintCapabilities and
/// Get-PrintConfiguration fail with 0x80004005. `STDNAMES.GPD` is
/// catalog-signed and is not a PE image.
pub const UNIDRV_FILES: [&str; 4] = ["UNIDRV.DLL", "UNIDRVUI.DLL", "UNIRES.DLL", "STDNAMES.GPD"];

/// True for a driver file that is a PE image (a DLL).
pub fn is_pe_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".dll")
}

/// Common name of the certificate that signs Windows' own files.
pub const MICROSOFT_SIGNER: &str = "Microsoft Windows";

/// How the installer adds the driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverAddOptions {
    /// Register our OEM UI plug-in (`wrongta_ui.dll`, with the INI that names
    /// it). Without it the driver has UniDrv's own property pages only.
    pub include_ui_plugin: bool,
}

/// The one place the driver-add options are chosen. `wrongta-tool install`
/// can add the UI plug-in with the hidden option `--ui-plugin`.
///
/// The driver is always added with `AddPrinterDriverW` and files in the
/// spooler's driver directory. Measured on Windows 11 26H2: full paths to
/// any other folder fail with 3019 (event 869), and `AddPrinterDriverExW`
/// with `APD_COPY_NEW_FILES` copied another vendor's older UniDrv files
/// from the driver directory over the shared version-3 copies, so that call
/// is not used at all. The UI plug-in stays out of the driver by default.
pub const DEFAULT_DRIVER_ADD: DriverAddOptions = DriverAddOptions {
    include_ui_plugin: false,
};

impl Default for DriverAddOptions {
    fn default() -> Self {
        DEFAULT_DRIVER_ADD
    }
}

/// Where a driver file comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    /// One of [`UNIDRV_FILES`]: must be verified as signed by Microsoft.
    MicrosoftUniDrv,
    /// Written by this installer (GPD, INI, OEM UI plug-in): must have
    /// exactly our bytes.
    Ours,
}

/// The files of one driver variant, as `DRIVER_INFO_3` names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverFileNames {
    pub driver: String,
    pub config: String,
    pub data: String,
    pub dependents: Vec<String>,
    /// Every file the driver needs, each once.
    pub files: Vec<(String, FileKind)>,
}

/// The files a driver variant with GPD `gpd` and INI `ini` registers.
pub fn driver_file_names(gpd: &str, ini: &str, include_ui_plugin: bool) -> DriverFileNames {
    let mut files: Vec<(String, FileKind)> = UNIDRV_FILES
        .iter()
        .map(|name| (name.to_string(), FileKind::MicrosoftUniDrv))
        .collect();
    files.push((gpd.to_string(), FileKind::Ours));
    if include_ui_plugin {
        files.push((ini.to_string(), FileKind::Ours));
        files.push((OEM_UI_DLL.to_string(), FileKind::Ours));
    }
    DriverFileNames {
        driver: "UNIDRV.DLL".to_string(),
        config: "UNIDRVUI.DLL".to_string(),
        data: gpd.to_string(),
        dependents: files.iter().map(|(name, _)| name.clone()).collect(),
        files,
    }
}

/// True for a plain file name: no folder, drive, stream or device part.
pub fn is_bare_file_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

/// What holds a file name in the shared driver directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// No file of that name.
    Absent,
    /// A regular file (links and junctions are refused before this).
    Present {
        /// Its signature was verified and the signer is exactly
        /// [`MICROSOFT_SIGNER`].
        microsoft: bool,
        /// Common name of the signer, verified or not.
        signer: Option<String>,
        /// Its bytes equal the file this installer would write.
        same_bytes: bool,
        sha256: [u8; 32],
    },
}

/// What to do with one driver file name in the shared driver directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Placement {
    /// (a) The name is free: write our file (UniDrv: Microsoft's) under it
    /// (fail if it exists), pass the bare name, delete it afterwards.
    CopyIn,
    /// (b) The file there has exactly our bytes, or it is Microsoft's UniDrv
    /// file and the version-3 folder has no verified Microsoft copy: pass the
    /// bare name and never delete it.
    UseInPlace,
    /// (c) A UniDrv name is taken in the shared driver directory (by another
    /// vendor's copy or by a Microsoft copy) and the version-3 folder has
    /// Microsoft's file: pass the full path of that file for this entry
    /// (tested on Windows 11 26H2: the shared version-3 files stay
    /// unchanged). A bare name would let `AddPrinterDriverW`, which copies
    /// files it sees as newer, replace the version-3 copy other drivers use.
    UseVersion3Path,
    /// Stop with this message.
    Refuse(String),
}

/// True when a signature was verified, the signer is exactly
/// [`MICROSOFT_SIGNER`] and its chain ends in a Microsoft root
/// (`CERT_CHAIN_POLICY_MICROSOFT_ROOT`).
pub fn is_microsoft_signer(verified: bool, signer: Option<&str>, microsoft_root: bool) -> bool {
    verified && microsoft_root && signer == Some(MICROSOFT_SIGNER)
}

/// The verdict of `CertVerifyCertificateChainPolicy` with
/// `CERT_CHAIN_POLICY_MICROSOFT_ROOT` (dwFlags 0): a Microsoft root only
/// when the call succeeded and the policy reports no error (for example
/// `CERT_E_UNTRUSTEDROOT`, 0x800B0109, for another root).
pub fn microsoft_root_verdict(call_ok: bool, policy_error: u32) -> bool {
    call_ok && policy_error == 0
}

/// `paths` without repeats, compared without regard to ASCII case or a
/// trailing separator (the first spelling is kept).
pub fn dedupe_paths_ignore_case(paths: Vec<std::path::PathBuf>) -> Vec<std::path::PathBuf> {
    let key = |path: &std::path::Path| {
        path.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_ascii_lowercase()
    };
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    for path in paths {
        if !out.iter().any(|known| key(known) == key(&path)) {
            out.push(path);
        }
    }
    out
}

/// What the version-3 folder holds under a name the driver will use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version3State {
    Absent,
    Present {
        microsoft: bool,
        /// Common name of the signer, verified or not (UniDrv files only).
        signer: Option<String>,
        sha256: [u8; 32],
    },
}

/// What a file of ours that this run did not write, and that differs from the
/// one it would write, most likely is.
fn leftover_origin(name: &str, sha256: &[u8; 32]) -> String {
    match published_since(PUBLISHED_GPDS, name, sha256) {
        Some(since) => format!("It is the file of an older version (Wrongta {since})"),
        None => "Another version of Wrongta or an interrupted installation left it".to_string(),
    }
}

/// Before the add, each version-3 file the driver names must be absent,
/// or (UniDrv) verified Microsoft's with the SHA-256 of the file we pass,
/// or (ours) exactly the file we pass. Otherwise the add could replace a
/// shared file other drivers use.
pub fn version3_precheck(
    dir3: &str,
    name: &str,
    kind: FileKind,
    state: &Version3State,
    passed: &[u8; 32],
) -> Result<(), String> {
    match (kind, state) {
        (_, Version3State::Absent) => Ok(()),
        (FileKind::MicrosoftUniDrv, Version3State::Present { microsoft: true, sha256, .. })
        | (FileKind::Ours, Version3State::Present { sha256, .. })
            if sha256 == passed =>
        {
            Ok(())
        }
        (FileKind::MicrosoftUniDrv, Version3State::Present { microsoft: false, .. }) => Err(format!(
            "{dir3}\\{name} is not verified as Microsoft's file. The add could replace a shared \
             file other drivers use, so no driver was added"
        )),
        // Only this project uses these names, so no other driver needs the file.
        (FileKind::Ours, Version3State::Present { sha256, .. }) => Err(format!(
            "{dir3}\\{name} differs from the file this installer passes. {}. No driver was \
             added. If no installed \"Rongta Receipt\" driver uses the file, delete it from an \
             administrator prompt with `del \"{dir3}\\{name}\"` and run install again",
            leftover_origin(name, sha256)
        )),
        (_, Version3State::Present { sha256, .. }) => Err(format!(
            "{dir3}\\{name} differs from the file this installer passes (SHA-256 {} there, {} \
             passed). The add could replace a shared file other drivers use, so no driver was \
             added",
            hex(sha256),
            hex(passed)
        )),
    }
}

/// The version-3 files to restore from the backup after the add: every
/// file that existed before and is now different or missing.
pub fn files_to_restore(before: &UniDrvHashes, after: &UniDrvHashes) -> Vec<String> {
    before
        .iter()
        .filter_map(|(name, old)| {
            let old = (*old)?;
            let now = after
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(name))
                .and_then(|(_, hash)| *hash);
            (now != Some(old)).then(|| name.clone())
        })
        .collect()
}

/// What one version-3 file holds after the add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileNow {
    Absent,
    Hash([u8; 32]),
    /// Why it could not be read. That says nothing about its contents.
    Unreadable(String),
}

/// The version-3 files after the add, compared with before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AfterAdd {
    /// The hashes to judge the driver by. An unreadable file counts as the
    /// file it should be, because its own problem is in `unreadable`.
    pub hashes: Vec<(String, Option<[u8; 32]>)>,
    /// Files known to have changed or vanished (see [`files_to_restore`]). An
    /// unreadable file is not among them: rewriting a shared driver file on
    /// suspicion would do more harm than the add.
    pub restore: Vec<String>,
    /// One message for each unreadable file.
    pub unreadable: Vec<String>,
}

/// Compare the files `now` with those `before` the add, which passed the
/// files `passed`.
pub fn compare_after_add(
    before: &UniDrvHashes,
    now: &[(String, FileNow)],
    passed: &[(String, [u8; 32])],
) -> AfterAdd {
    let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let mut unreadable = Vec::new();
    let hashes: Vec<(String, Option<[u8; 32]>)> = now
        .iter()
        .map(|(name, state)| {
            let hash = match state {
                FileNow::Absent => None,
                FileNow::Hash(hash) => Some(*hash),
                FileNow::Unreadable(error) => {
                    unreadable.push(error.clone());
                    let old = before.iter().find(|(n, _)| same(n, name)).and_then(|(_, h)| *h);
                    old.or_else(|| passed.iter().find(|(n, _)| same(n, name)).map(|(_, h)| *h))
                }
            };
            (name.clone(), hash)
        })
        .collect();
    AfterAdd {
        restore: files_to_restore(before, &hashes),
        hashes,
        unreadable,
    }
}

/// Files that were there `before` the add and that Windows deleted together
/// with the driver, apart from those in `restored`.
pub fn deleted_with_driver(
    before: &UniDrvHashes,
    now: &[(String, FileNow)],
    restored: &[String],
) -> Vec<String> {
    now.iter()
        .filter(|(name, state)| {
            *state == FileNow::Absent
                && !restored.contains(name)
                && before.iter().any(|(n, hash)| n == name && hash.is_some())
        })
        .map(|(name, _)| name.clone())
        .collect()
}

/// A case-insensitive name match requires verification before the installer
/// can keep the driver and proceed to the queues.
pub fn driver_name_matches(registered: &str, variant: &str) -> bool {
    registered.eq_ignore_ascii_case(variant)
}

/// The registered driver must have no language monitor and RAW as its
/// default datatype.
pub fn driver_settings_problems(monitor: Option<&str>, datatype: Option<&str>) -> Vec<String> {
    let mut problems = Vec::new();
    if let Some(monitor) = monitor.filter(|m| !m.is_empty()) {
        problems.push(format!("The driver has the language monitor {monitor:?}."));
    }
    if !datatype.is_some_and(|d| d.eq_ignore_ascii_case("RAW")) {
        problems.push(format!(
            "The default datatype is {}. This driver requires RAW.",
            datatype.map_or("unset".to_string(), |d| format!("{d:?}"))
        ));
    }
    problems
}

/// How a signer is named in messages.
pub fn signer_text(signer: Option<&str>) -> String {
    match signer {
        Some(name) => format!("\"{name}\""),
        None => "no valid signature".to_string(),
    }
}

/// Decide what to do with `name` in the shared driver directory `dir`.
/// `version3_microsoft` tells whether `dir\3` holds a verified Microsoft
/// file of that name.
pub fn decide_placement(
    dir: &str,
    name: &str,
    kind: FileKind,
    found: &Found,
    version3_microsoft: bool,
) -> Placement {
    let Found::Present {
        microsoft,
        signer,
        same_bytes,
        sha256,
    } = found
    else {
        return Placement::CopyIn;
    };
    match kind {
        FileKind::MicrosoftUniDrv if version3_microsoft => Placement::UseVersion3Path,
        FileKind::MicrosoftUniDrv if *microsoft => Placement::UseInPlace,
        FileKind::MicrosoftUniDrv => Placement::Refuse(format!(
            "{dir}\\{name} is not Microsoft's UniDrv file (signer: {}): {} holds this name in \
             the shared driver folder, and {dir}\\3 has no verified Microsoft copy of it. \
             Nothing was overwritten and no driver was added",
            signer_text(signer.as_deref()),
            match signer {
                Some(_) => "another vendor's copy",
                None => "a damaged file or another vendor's copy",
            }
        )),
        FileKind::Ours if *same_bytes => Placement::UseInPlace,
        FileKind::Ours => Placement::Refuse(format!(
            "{dir}\\{name} already exists and differs from the file this installer writes. {}. \
             It was left alone and no driver was added. If no other installation is running, \
             delete it from an administrator prompt with `del \"{dir}\\{name}\"` and run install \
             again",
            leftover_origin(name, sha256)
        )),
    }
}

/// Index of the highest file version (a missing version ranks lowest; on a
/// tie the first wins). `None` for an empty list.
pub fn pick_highest_version(versions: &[Option<u64>]) -> Option<usize> {
    let mut best: Option<(usize, Option<u64>)> = None;
    for (index, version) in versions.iter().enumerate() {
        if best.is_none_or(|(_, top)| *version > top) {
            best = Some((index, *version));
        }
    }
    best.map(|(index, _)| index)
}

/// `dwFileVersionMS:dwFileVersionLS` of the `VS_FIXEDFILEINFO` that follows
/// the `VS_VERSION_INFO` key in a PE image's version resource. The same text
/// elsewhere in the image, without that structure, is skipped.
pub fn pe_file_version(bytes: &[u8]) -> Option<u64> {
    let key: Vec<u8> = "VS_VERSION_INFO"
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let word = |at: usize| -> Option<u64> {
        Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as u64)
    };
    bytes
        .windows(key.len())
        .enumerate()
        .filter(|(_, window)| *window == key.as_slice())
        .find_map(|(position, _)| {
            // The structure starts on the next 32-bit boundary: at most 3
            // padding bytes (counted from the key, whose own alignment is not
            // known here).
            let start = position + key.len();
            let offset = (start..start + 4).find(|&at| word(at) == Some(0xFEEF_04BD))?;
            Some((word(offset + 8)? << 32) | word(offset + 12)?)
        })
}

/// `a.b.c.d` form of a [`pe_file_version`].
pub fn version_text(version: Option<u64>) -> String {
    match version {
        Some(v) => format!(
            "{}.{}.{}.{}",
            v >> 48,
            (v >> 32) & 0xFFFF,
            (v >> 16) & 0xFFFF,
            v & 0xFFFF
        ),
        None => "unknown version".to_string(),
    }
}

/// True when `path` names a file directly inside `folder` (compared
/// without regard to ASCII case or a trailing backslash).
pub fn is_in_folder(path: &str, folder: &str) -> bool {
    let Some((parent, file)) = path.rsplit_once('\\') else {
        return false;
    };
    !file.is_empty() && parent.eq_ignore_ascii_case(folder.trim_end_matches('\\'))
}

/// The registered files whose place and signature are checked after an
/// add: the driver and config file, every dependent DLL and the shared
/// non-DLL UniDrv files (`STDNAMES.GPD`), each once.
pub fn files_to_verify(driver: &str, config: &str, dependents: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let candidates = [driver.to_string(), config.to_string()]
        .into_iter()
        .chain(
            dependents
                .iter()
                .filter(|path| {
                    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
                    is_pe_name(file)
                        || UNIDRV_FILES
                            .iter()
                            .any(|name| !is_pe_name(name) && name.eq_ignore_ascii_case(file))
                })
                .cloned(),
        );
    for path in candidates {
        if !out.iter().any(|known| known.eq_ignore_ascii_case(&path)) {
            out.push(path);
        }
    }
    out
}

/// These fields describe the registration returned by the spooler at level 3.
#[derive(Debug, Clone)]
pub struct DriverRegistration {
    pub version: u32,
    pub name: String,
    pub environment: String,
    pub driver: String,
    pub data: String,
    pub config: String,
    pub dependents: Vec<String>,
    pub monitor: Option<String>,
    pub datatype: Option<String>,
    pub help: Option<String>,
}

/// What a [`Difference`] is about, because each kind needs other advice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DifferenceKind {
    /// The registration is not the one this version makes.
    Registration,
    /// A file of this project is missing (no hash) or has other contents.
    OurFile {
        name: String,
        sha256: Option<[u8; 32]>,
    },
    /// A shared UniDrv file is missing or not Microsoft's. Removing the
    /// driver does not repair that.
    UniDrvFile { name: String },
    /// Something could not be read or verified now, which says nothing
    /// about its contents.
    Unverified,
}

/// One way in which an installed driver is not what this version installs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub kind: DifferenceKind,
    /// A full sentence for the user.
    pub text: String,
}

impl Difference {
    pub fn new(kind: DifferenceKind, text: impl Into<String>) -> Self {
        Difference {
            kind,
            text: text.into(),
        }
    }
}

/// The texts of [`driver_differences`].
pub fn existing_driver_problems(
    registered: &DriverRegistration,
    name: &str,
    environment: &str,
    version3: &str,
    names: &DriverFileNames,
    expected: &[(String, [u8; 32])],
    states: &[(String, Result<Version3State, String>)],
) -> Vec<String> {
    driver_differences(registered, name, environment, version3, names, expected, states)
        .into_iter()
        .map(|difference| difference.text)
        .collect()
}

/// Windows can update shared UniDrv files, so their Microsoft signatures
/// establish their origin. Our files must match the installer payload exactly.
pub fn driver_differences(
    registered: &DriverRegistration,
    name: &str,
    environment: &str,
    version3: &str,
    names: &DriverFileNames,
    expected: &[(String, [u8; 32])],
    states: &[(String, Result<Version3State, String>)],
) -> Vec<Difference> {
    let mut problems = driver_settings_problems(
        registered.monitor.as_deref(),
        registered.datatype.as_deref(),
    );
    if let Some(help) = registered.help.as_deref().filter(|h| !h.is_empty()) {
        problems.push(format!("The driver has the unexpected help file {help:?}."));
    }
    if registered.version != 3 {
        problems.push(format!(
            "The registered driver version is {}. This installer requires version 3.",
            registered.version
        ));
    }
    if registered.name != name {
        problems.push(format!(
            "The registered name {:?} differs from {name:?}.",
            registered.name
        ));
    }
    if registered.environment != environment {
        problems.push(format!(
            "The registered environment {:?} differs from {environment:?}.",
            registered.environment
        ));
    }
    let matches_path = |path: &str, file: &str| {
        is_in_folder(path, version3)
            && path
                .rsplit('\\')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(file))
    };
    for (role, path, file) in [
        ("driver", &registered.driver, &names.driver),
        ("data", &registered.data, &names.data),
        ("configuration", &registered.config, &names.config),
    ] {
        if !matches_path(path, file) {
            problems.push(format!(
                "The {role} path {path:?} differs from {version3}\\{file}."
            ));
        }
    }
    // The installer passes every file as a dependent file. Windows 11 leaves
    // the driver, data and configuration file out of the list it returns, so
    // those three may be absent. Their own fields were checked above.
    let (mut listed_elsewhere, mut remaining): (Vec<String>, Vec<String>) =
        names.dependents.iter().cloned().partition(|file| {
            [&names.driver, &names.data, &names.config]
                .iter()
                .any(|main| main.eq_ignore_ascii_case(file))
        });
    for path in &registered.dependents {
        if let Some(index) = remaining.iter().position(|file| matches_path(path, file)) {
            remaining.swap_remove(index);
        } else if let Some(index) =
            listed_elsewhere.iter().position(|file| matches_path(path, file))
        {
            listed_elsewhere.swap_remove(index);
        } else {
            problems.push(format!(
                "The driver lists an unexpected dependent file {path:?}."
            ));
        }
    }
    for file in remaining {
        problems.push(format!(
            "The dependent file {version3}\\{file} is missing from the registration."
        ));
    }
    let mut differences: Vec<Difference> = problems
        .into_iter()
        .map(|text| Difference::new(DifferenceKind::Registration, text))
        .collect();
    for (file, kind) in &names.files {
        let ours = |sha256: Option<[u8; 32]>| DifferenceKind::OurFile {
            name: file.clone(),
            sha256,
        };
        let unidrv = || DifferenceKind::UniDrvFile { name: file.clone() };
        let state = states.iter().find(|(n, _)| n.eq_ignore_ascii_case(file));
        let (what, text) = match state {
            None => (
                DifferenceKind::Unverified,
                format!("The installer could not verify {file}."),
            ),
            Some((_, Err(error))) => (
                DifferenceKind::Unverified,
                format!("Verification of {file} failed ({error})."),
            ),
            Some((_, Ok(Version3State::Absent))) => (
                match kind {
                    FileKind::MicrosoftUniDrv => unidrv(),
                    FileKind::Ours => ours(None),
                },
                format!("{file} is missing."),
            ),
            Some((
                _,
                Ok(Version3State::Present {
                    microsoft,
                    signer,
                    sha256,
                }),
            )) => match kind {
                FileKind::MicrosoftUniDrv if *microsoft => continue,
                FileKind::MicrosoftUniDrv => (
                    unidrv(),
                    format!(
                        "{file} is not Microsoft's file (signer: {}).",
                        signer_text(signer.as_deref())
                    ),
                ),
                FileKind::Ours => {
                    let text = match expected.iter().find(|(n, _)| n.eq_ignore_ascii_case(file)) {
                        Some((_, hash)) if hash == sha256 => continue,
                        Some(_) => {
                            format!("The SHA-256 hash of {file} differs from the installer copy.")
                        }
                        None => format!("The expected SHA-256 hash of {file} is unavailable."),
                    };
                    (ours(Some(*sha256)), text)
                }
            },
        };
        differences.push(Difference::new(what, text));
    }
    differences
}

/// A file of the driver as the spooler lists it after the add.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredFile {
    pub path: String,
    /// Directly inside the version-3 folder.
    pub in_version3: bool,
    /// Verified as signed by [`MICROSOFT_SIGNER`].
    pub microsoft: bool,
    /// Our UI plug-in with exactly our bytes (only when it is included).
    pub ours: bool,
    pub signer: Option<String>,
}

/// SHA-256 per UniDrv name (`None`: absent).
pub type UniDrvHashes = [(String, Option<[u8; 32]>)];

/// Everything wrong after an add (empty: the driver is fine).
///
/// Every registered DLL must be in the version-3 folder and Microsoft's
/// (or our plug-in by hash). Each shared UniDrv file of the version-3
/// folder must have the SHA-256 it had before the add, or, if it was
/// missing, the SHA-256 of the Microsoft file passed for that name.
pub fn after_add_problems(
    files: &[RegisteredFile],
    before: &UniDrvHashes,
    after: &UniDrvHashes,
    passed: &[(String, [u8; 32])],
) -> Vec<String> {
    let mut problems = Vec::new();
    for file in files {
        if !file.in_version3 {
            problems.push(format!(
                "{} is registered outside the version-3 driver folder",
                file.path
            ));
        }
        if !file.microsoft && !file.ours {
            problems.push(format!(
                "{} is neither Microsoft's nor this installer's file (signer: {})",
                file.path,
                signer_text(file.signer.as_deref())
            ));
        }
    }
    for name in UNIDRV_FILES {
        let lookup = |list: &UniDrvHashes| {
            list.iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(name))
                .and_then(|(_, hash)| *hash)
        };
        let now = lookup(after);
        let expected = match lookup(before) {
            Some(old) => Some(old),
            None => passed
                .iter()
                .find(|(other, _)| other.eq_ignore_ascii_case(name))
                .map(|(_, hash)| *hash),
        };
        match (expected, now) {
            (Some(expected), Some(now)) if expected == now => {}
            (Some(expected), Some(now)) => problems.push(format!(
                "the shared {name} of the version-3 driver folder is not the expected file \
                 (SHA-256 {} expected, {} found); every UniDrv printer uses it",
                hex(&expected),
                hex(&now)
            )),
            (Some(_), None) => problems.push(format!(
                "the shared {name} of the version-3 driver folder is missing after the add"
            )),
            (None, _) => problems.push(format!(
                "no Microsoft {name} was passed to the spooler, so the version-3 copy cannot be \
                 checked"
            )),
        }
    }
    problems
}

/// Verdict of one check-only line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// An incomplete check blocks a driver plan. Advisory checks appear
    /// only in the report and do not affect its result.
    Skipped,
}

/// One `CHECK <name>: PASS|FAIL|SKIPPED <detail>` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckLine {
    pub name: String,
    pub verdict: Verdict,
    pub detail: String,
}

/// True for an error text that means "access denied".
pub fn is_access_denied(text: &str) -> bool {
    text.contains("os error 5)") || text.contains("Access is denied")
}

impl CheckLine {
    pub fn pass(name: &str, detail: &str) -> Self {
        CheckLine {
            name: name.to_string(),
            verdict: Verdict::Pass,
            detail: detail.to_string(),
        }
    }

    pub fn fail(name: &str, detail: &str) -> Self {
        CheckLine {
            name: name.to_string(),
            verdict: Verdict::Fail,
            detail: detail.to_string(),
        }
    }

    pub fn skipped(name: &str, detail: &str) -> Self {
        CheckLine {
            name: name.to_string(),
            verdict: Verdict::Skipped,
            detail: detail.to_string(),
        }
    }

    /// A failed step: SKIPPED when it failed only for lack of rights,
    /// otherwise FAIL.
    pub fn from_error(name: &str, error: &str) -> Self {
        if is_access_denied(error) {
            Self::skipped(name, &format!("needs rights this account does not have: {error}"))
        } else {
            CheckLine::fail(name, error)
        }
    }
}

/// The check-only report and whether it passed. `needed` are the checks an
/// installation makes: it does not start when one fails or is skipped, so
/// neither may pass here. A skipped line of `other` does not matter.
pub fn render_check_report(needed: &[CheckLine], other: &[CheckLine]) -> (String, bool) {
    let mut out = String::new();
    for line in needed.iter().chain(other) {
        let verdict = match line.verdict {
            Verdict::Pass => "PASS",
            Verdict::Fail => "FAIL",
            Verdict::Skipped => "SKIPPED",
        };
        out.push_str(&format!("CHECK {}: {verdict} {}\n", line.name, line.detail));
    }
    let count = |lines: &[CheckLine], verdict| lines.iter().filter(|l| l.verdict == verdict).count();
    let failed = count(needed, Verdict::Fail) + count(other, Verdict::Fail);
    let skipped = count(needed, Verdict::Skipped);
    let result = match (failed, skipped) {
        (0, 0) => "PASS".to_string(),
        (0, skipped) => format!("INCOMPLETE ({skipped} skipped, run as administrator)"),
        (failed, _) => format!("FAIL ({failed} failed)"),
    };
    out.push_str(&format!("CHECK-ONLY RESULT: {result}\n"));
    (out, failed == 0 && skipped == 0)
}

/// The FAIL and SKIPPED lines as one error text for the installer.
pub fn failures_text(lines: &[CheckLine]) -> String {
    let failures: Vec<String> = lines
        .iter()
        .filter(|l| l.verdict != Verdict::Pass)
        .map(|l| format!("{}: {}", l.name, l.detail))
        .collect();
    if failures.is_empty() {
        "the install plan failed".to_string()
    } else {
        failures.join("; ")
    }
}

/// Check line for UniDrv files staged in the version-3 folder's `New` sub
/// folder (`staged`, file names found there). Windows moves such files over
/// the shared version-3 copies at the next reboot (a pending rename of the
/// spooler), so any of them fails the plan: the shared files the driver is
/// checked against would not be the ones used after a reboot.
pub fn staged_unidrv_check(staged: &[&str]) -> CheckLine {
    const NAME: &str = r"staged UniDrv (3\New)";
    if staged.is_empty() {
        CheckLine::pass(NAME, "none")
    } else {
        CheckLine::fail(
            NAME,
            &format!(
                "{} waiting in the version-3 folder's New sub folder would replace the shared \
                 UniDrv files at the next reboot. Nothing was changed. Do not reboot or install \
                 before an administrator has checked these files",
                staged.join(", ")
            ),
        )
    }
}

pub fn plan_is_clean(lines: &[CheckLine]) -> bool {
    lines.iter().all(|l| l.verdict == Verdict::Pass)
}

/// The first 8 bytes of a SHA-256 in hex.
pub fn hash_prefix(hash: &[u8; 32]) -> String {
    hex(&hash[..8])
}

/// How a signature verdict is shown.
pub fn signature_text(signer: Option<&str>, verified: bool, microsoft_root: bool) -> String {
    format!(
        "signer {}, signature {}, Microsoft root {}",
        signer_text(signer),
        if verified { "valid" } else { "not valid" },
        if microsoft_root { "yes" } else { "no" }
    )
}

/// How a placement decision is shown.
pub fn placement_text(placement: &Placement) -> String {
    match placement {
        Placement::CopyIn => "(a) copy in under its own name".to_string(),
        Placement::UseInPlace => "(b) use the file in place".to_string(),
        Placement::UseVersion3Path => "(c) pass the full path of the version-3 copy".to_string(),
        Placement::Refuse(reason) => format!("refuse: {reason}"),
    }
}

/// The installer's two phases. `plan` only reads and checks; `apply` is the
/// only step that changes anything.
pub trait PlanApply {
    type Plan;
    type Applied;
    /// Read-only checks; `None` when a check failed (see `lines`).
    fn plan(&mut self, lines: &mut Vec<CheckLine>) -> Option<Self::Plan>;
    /// Make the changes of a clean plan.
    fn apply(&mut self, plan: Self::Plan) -> Self::Applied;
}

/// What [`run_plan`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum RunOutcome<A> {
    /// Check-only: planned, nothing applied.
    Checked,
    /// The plan failed; nothing applied.
    PlanFailed,
    Applied(A),
}

/// Plan, and apply only when not `check_only` and the plan is clean.
pub fn run_plan<S: PlanApply>(
    steps: &mut S,
    check_only: bool,
    lines: &mut Vec<CheckLine>,
) -> RunOutcome<S::Applied> {
    let plan = steps.plan(lines);
    if check_only {
        return RunOutcome::Checked;
    }
    match plan {
        Some(plan) if plan_is_clean(lines) => RunOutcome::Applied(steps.apply(plan)),
        _ => RunOutcome::PlanFailed,
    }
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Upper-case hex (catalog member tags).
pub fn hex_upper(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect()
}

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of `data` (FIPS 180-4).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut tail = Vec::with_capacity(128);
    let full = data.len() - data.len() % 64;
    tail.extend_from_slice(&data[full..]);
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&bit_len.to_be_bytes());
    for block in data[..full].chunks_exact(64).chain(tail.chunks_exact(64)) {
        let mut w = [0u32; 64];
        for (slot, word) in w.iter_mut().zip(block.chunks_exact(4)) {
            *slot = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for (k, wi) in K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(*k)
                .wrapping_add(*wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (state, value) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *state = state.wrapping_add(value);
        }
    }
    let mut out = [0u8; 32];
    for (chunk, word) in out.chunks_exact_mut(4).zip(h) {
        chunk.copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod staged_tests {
    use super::*;

    #[test]
    fn staged_unidrv_files_fail_the_plan() {
        let none = staged_unidrv_check(&[]);
        assert_eq!(none.verdict, Verdict::Pass);
        for staged in [&["UNIDRV.DLL"][..], &["UNIDRVUI.DLL", "UNIRES.DLL"][..]] {
            let line = staged_unidrv_check(staged);
            assert_eq!(line.verdict, Verdict::Fail);
            for name in staged {
                assert!(line.detail.contains(name), "{}", line.detail);
            }
            assert!(!plan_is_clean(&[CheckLine::pass("x", "y"), line]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(
            hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex(&sha256(&vec![b'a'; 1_000_000])),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
        let hashes: Vec<_> = (54..=66).map(|n| sha256(&vec![0u8; n])).collect();
        for (i, a) in hashes.iter().enumerate() {
            assert!(hashes[i + 1..].iter().all(|b| b != a));
        }
    }

    #[test]
    fn the_default_leaves_the_ui_plugin_out() {
        assert!(!DEFAULT_DRIVER_ADD.include_ui_plugin);
        assert_eq!(DriverAddOptions::default(), DEFAULT_DRIVER_ADD);
    }

    #[test]
    fn file_names_with_and_without_the_ui_plugin() {
        let with = driver_file_names("WRONGTA_80_203.GPD", "WRONGTA_80_203.INI", true);
        assert_eq!(with.driver, "UNIDRV.DLL");
        assert_eq!(with.config, "UNIDRVUI.DLL");
        assert_eq!(with.data, "WRONGTA_80_203.GPD");
        assert_eq!(
            with.dependents,
            [
                "UNIDRV.DLL",
                "UNIDRVUI.DLL",
                "UNIRES.DLL",
                "STDNAMES.GPD",
                "WRONGTA_80_203.GPD",
                "WRONGTA_80_203.INI",
                OEM_UI_DLL
            ]
        );
        for (name, _) in &with.files {
            assert!(is_bare_file_name(name), "{name}");
        }
        let without = driver_file_names("WRONGTA_80_203.GPD", "WRONGTA_80_203.INI", false);
        assert_eq!(
            without.dependents,
            [
                "UNIDRV.DLL",
                "UNIDRVUI.DLL",
                "UNIRES.DLL",
                "STDNAMES.GPD",
                "WRONGTA_80_203.GPD"
            ]
        );
        assert_eq!(without.files.len(), 5);
        assert_eq!(
            without.files[3],
            ("STDNAMES.GPD".to_string(), FileKind::MicrosoftUniDrv)
        );
    }

    #[test]
    fn stdnames_is_verified_after_an_add_but_our_gpd_is_not_a_microsoft_file() {
        let v3 = r"C:\Windows\System32\spool\DRIVERS\x64\3";
        let deps: Vec<String> = ["UNIRES.DLL", "STDNAMES.GPD", "WRONGTA_80_203.GPD"]
            .iter()
            .map(|n| format!("{v3}\\{n}"))
            .collect();
        let list = files_to_verify(&format!("{v3}\\UNIDRV.DLL"), &format!("{v3}\\UNIDRVUI.DLL"), &deps);
        assert_eq!(list.len(), 4, "{list:?}");
        assert!(list.iter().any(|p| p.ends_with("STDNAMES.GPD")));
        assert!(!list.iter().any(|p| p.ends_with("WRONGTA_80_203.GPD")));
        assert!(is_pe_name("unidrv.dll") && !is_pe_name("STDNAMES.GPD"));
    }

    #[test]
    fn bare_file_names_only() {
        for good in ["UNIDRV.DLL", "wrongta_ui.dll", "WRONGTA_80_203.GPD"] {
            assert!(is_bare_file_name(good), "{good}");
        }
        for bad in [
            "",
            ".",
            "..",
            "..\\UNIDRV.DLL",
            "a/b.dll",
            "C:x.dll",
            "x.dll:stream",
            "x.dll.",
            "x.dll ",
            "\\\\?\\C:\\x.dll",
            "x\u{0}.dll",
        ] {
            assert!(!is_bare_file_name(bad), "{bad:?}");
        }
        assert!(!is_bare_file_name(&"a".repeat(65)));
    }

    fn present(microsoft: bool, signer: Option<&str>, same_bytes: bool) -> Found {
        Found::Present {
            microsoft,
            signer: signer.map(str::to_string),
            same_bytes,
            sha256: [7; 32],
        }
    }

    const DIR: &str = "C:\\Windows\\System32\\spool\\drivers\\x64";

    #[test]
    fn a_free_names_are_copied_in() {
        for kind in [FileKind::MicrosoftUniDrv, FileKind::Ours] {
            for v3 in [false, true] {
                assert_eq!(
                    decide_placement(DIR, "UNIDRV.DLL", kind, &Found::Absent, v3),
                    Placement::CopyIn
                );
            }
        }
    }

    #[test]
    fn b_a_microsoft_unidrv_in_place_is_used() {
        let found = present(true, Some(MICROSOFT_SIGNER), false);
        // The Microsoft file in place is used only when there is no verified
        // version-3 copy. Otherwise, the full path to that copy takes precedence,
        // even when the file in place is also a Microsoft copy, which was
        // observed for x64\STDNAMES.GPD.
        for name in ["UNIDRV.DLL", "STDNAMES.GPD"] {
            assert_eq!(
                decide_placement(DIR, name, FileKind::MicrosoftUniDrv, &found, false),
                Placement::UseInPlace
            );
            assert_eq!(
                decide_placement(DIR, name, FileKind::MicrosoftUniDrv, &found, true),
                Placement::UseVersion3Path
            );
        }
        assert_eq!(
            decide_placement(DIR, "WRONGTA_80_203.GPD", FileKind::Ours, &present(false, None, true), false),
            Placement::UseInPlace
        );
    }

    #[test]
    fn c_another_vendors_unidrv_uses_the_version3_path() {
        // Rongta's leftover 6.1.7601 copies: signed, but not by Microsoft.
        // Same bytes or not, the bare name is never passed.
        for same_bytes in [false, true] {
            let found = present(false, Some("Rongta Technology"), same_bytes);
            assert_eq!(
                decide_placement(DIR, "UNIDRVUI.DLL", FileKind::MicrosoftUniDrv, &found, true),
                Placement::UseVersion3Path
            );
        }
    }

    #[test]
    fn refused_when_version3_has_no_microsoft_copy() {
        let found = present(false, Some("Rongta Technology"), false);
        let Placement::Refuse(reason) =
            decide_placement(DIR, "UNIDRV.DLL", FileKind::MicrosoftUniDrv, &found, false)
        else {
            panic!("not refused");
        };
        assert!(reason.contains(&format!("{DIR}\\UNIDRV.DLL")), "{reason}");
        assert!(reason.contains("\"Rongta Technology\""), "{reason}");
        assert!(
            reason.contains("another vendor's copy holds this name in the shared driver folder"),
            "{reason}"
        );
        let unsigned = present(false, None, false);
        let Placement::Refuse(reason) =
            decide_placement(DIR, "UNIRES.DLL", FileKind::MicrosoftUniDrv, &unsigned, false)
        else {
            panic!("not refused");
        };
        assert!(reason.contains("no valid signature"), "{reason}");
        assert!(reason.contains("a damaged file or another vendor's copy"), "{reason}");
        // A Microsoft signature does not make a different file ours.
        let other = present(true, Some(MICROSOFT_SIGNER), false);
        for v3 in [false, true] {
            assert!(matches!(
                decide_placement(DIR, "WRONGTA_80_203.GPD", FileKind::Ours, &other, v3),
                Placement::Refuse(reason) if reason.contains("differs")
            ));
        }
    }

    #[test]
    fn microsoft_signer_needs_a_verified_exact_name_and_root() {
        assert!(is_microsoft_signer(true, Some("Microsoft Windows"), true));
        assert!(!is_microsoft_signer(false, Some("Microsoft Windows"), true));
        // The right name from a chain that ends in another root.
        assert!(!is_microsoft_signer(true, Some("Microsoft Windows"), false));
        assert!(!is_microsoft_signer(true, Some("Microsoft Windows Publisher"), true));
        assert!(!is_microsoft_signer(true, Some("microsoft windows"), true));
        assert!(!is_microsoft_signer(true, None, true));
    }

    struct FakeSteps {
        plan_ok: bool,
        planned: usize,
        applied: usize,
    }

    impl PlanApply for FakeSteps {
        type Plan = ();
        type Applied = &'static str;
        fn plan(&mut self, lines: &mut Vec<CheckLine>) -> Option<()> {
            self.planned += 1;
            if self.plan_ok {
                lines.push(CheckLine::pass("x", "ok"));
                Some(())
            } else {
                lines.push(CheckLine::fail("x", "bad"));
                None
            }
        }
        fn apply(&mut self, _plan: ()) -> &'static str {
            self.applied += 1;
            "applied"
        }
    }

    #[test]
    fn check_only_never_applies() {
        for plan_ok in [true, false] {
            let mut steps = FakeSteps {
                plan_ok,
                planned: 0,
                applied: 0,
            };
            let mut lines = Vec::new();
            assert_eq!(run_plan(&mut steps, true, &mut lines), RunOutcome::Checked);
            assert_eq!((steps.planned, steps.applied), (1, 0));
        }
        let mut steps = FakeSteps {
            plan_ok: true,
            planned: 0,
            applied: 0,
        };
        let mut lines = Vec::new();
        assert_eq!(run_plan(&mut steps, false, &mut lines), RunOutcome::Applied("applied"));
        assert_eq!(steps.applied, 1);
        let mut failing = FakeSteps {
            plan_ok: false,
            planned: 0,
            applied: 0,
        };
        let mut lines = Vec::new();
        assert_eq!(run_plan(&mut failing, false, &mut lines), RunOutcome::PlanFailed);
        assert_eq!(failing.applied, 0);
    }

    #[test]
    fn a_skipped_or_failed_line_blocks_apply() {
        struct Skips;
        impl PlanApply for Skips {
            type Plan = ();
            type Applied = ();
            fn plan(&mut self, lines: &mut Vec<CheckLine>) -> Option<()> {
                lines.push(CheckLine::from_error("dacl", "Access is denied. (os error 5)"));
                Some(())
            }
            fn apply(&mut self, _plan: ()) {
                panic!("apply must not run");
            }
        }
        let mut lines = Vec::new();
        assert_eq!(run_plan(&mut Skips, false, &mut lines), RunOutcome::PlanFailed);
        assert_eq!(lines[0].verdict, Verdict::Skipped);
        assert_eq!(run_plan(&mut Skips, true, &mut Vec::new()), RunOutcome::Checked);
    }

    #[test]
    fn check_report_lines_and_result() {
        let lines = vec![
            CheckLine::pass("source UNIDRV.DLL", "C:\\x\\UNIDRV.DLL"),
            CheckLine::from_error("dacl x64", "cannot open: Access is denied. (os error 5)"),
        ];
        let (text, ok) = render_check_report(&lines, &[]);
        assert!(!ok, "{text}");
        assert!(text.starts_with("CHECK source UNIDRV.DLL: PASS C:\\x\\UNIDRV.DLL\n"), "{text}");
        assert!(text.contains("CHECK dacl x64: SKIPPED needs rights"), "{text}");
        let incomplete = "CHECK-ONLY RESULT: INCOMPLETE (1 skipped, run as administrator)\n";
        assert!(text.ends_with(incomplete), "{text}");
        // A line that no installation depends on may be skipped.
        let (text, ok) = render_check_report(&lines[..1], &lines[1..]);
        assert!(ok, "{text}");
        assert!(text.contains("CHECK dacl x64: SKIPPED needs rights"), "{text}");
        assert!(text.ends_with("CHECK-ONLY RESULT: PASS\n"), "{text}");
        let (_, ok) = render_check_report(&[], &[CheckLine::fail("a", "b")]);
        assert!(!ok);
        let mut lines = lines;
        lines.push(CheckLine::fail("a", "b"));
        lines.push(CheckLine::from_error("c", "not found"));
        let (text, ok) = render_check_report(&lines, &[]);
        assert!(!ok);
        assert!(text.ends_with("CHECK-ONLY RESULT: FAIL (2 failed)\n"), "{text}");
        assert_eq!(
            failures_text(&lines),
            "dacl x64: needs rights this account does not have: cannot open: Access is denied. \
             (os error 5); a: b; c: not found"
        );
        assert!(!plan_is_clean(&lines));
        assert_eq!(hash_prefix(&[0xAB; 32]), "abababababababab");
        assert_eq!(
            signature_text(Some("Microsoft Windows"), true, false),
            "signer \"Microsoft Windows\", signature valid, Microsoft root no"
        );
        assert!(placement_text(&Placement::UseVersion3Path).starts_with("(c)"));
    }

    #[test]
    fn microsoft_root_policy_verdicts() {
        // Microsoft Root Certificate Authority 2010, dwFlags 0: dwError 0.
        assert!(microsoft_root_verdict(true, 0));
        // Another root (DigiCert Trusted Root G4): CERT_E_UNTRUSTEDROOT.
        assert!(!microsoft_root_verdict(true, 0x800B_0109));
        // The call itself failed.
        assert!(!microsoft_root_verdict(false, 0));
        assert!(!microsoft_root_verdict(false, 0x800B_0109));
    }

    #[test]
    fn source_folders_are_deduplicated_ignoring_case() {
        use std::path::PathBuf;
        let paths = vec![
            PathBuf::from("C:\\Windows\\System32\\spool\\drivers\\x64\\3"),
            PathBuf::from("C:\\Windows\\System32\\DriverStore\\FileRepository\\ntprint.inf_amd64_x\\Amd64"),
            PathBuf::from("C:\\WINDOWS\\system32\\DriverStore\\FileRepository\\ntprint.inf_amd64_x\\Amd64\\"),
            PathBuf::from("C:\\Windows\\System32"),
            PathBuf::from("c:\\windows\\system32"),
        ];
        let out = dedupe_paths_ignore_case(paths.clone());
        assert_eq!(out, vec![paths[0].clone(), paths[1].clone(), paths[3].clone()]);
        assert!(dedupe_paths_ignore_case(Vec::new()).is_empty());
    }

    #[test]
    fn version3_precheck_states() {
        let (ours, other) = ([1u8; 32], [2u8; 32]);
        let v3 = "C:\\d\\x64\\3";
        let unidrv = FileKind::MicrosoftUniDrv;
        let present = |microsoft, sha256| Version3State::Present {
            microsoft,
            signer: None,
            sha256,
        };
        // Absent: fine for every kind.
        for kind in [unidrv, FileKind::Ours] {
            assert!(version3_precheck(v3, "UNIDRV.DLL", kind, &Version3State::Absent, &ours).is_ok());
        }
        // Microsoft's with the same hash: fine.
        assert!(version3_precheck(v3, "UNIDRV.DLL", unidrv, &present(true, ours), &ours).is_ok());
        // Microsoft's with a different hash: refused.
        let err = version3_precheck(v3, "UNIDRV.DLL", unidrv, &present(true, other), &ours)
            .unwrap_err();
        assert!(err.contains("differs") && err.contains(&hex(&other)), "{err}");
        // Not Microsoft's (even with the same hash): refused.
        let err = version3_precheck(v3, "UNIRES.DLL", unidrv, &present(false, ours), &ours)
            .unwrap_err();
        assert!(err.contains("not verified as Microsoft's"), "{err}");
        assert!(err.contains("C:\\d\\x64\\3\\UNIRES.DLL"), "{err}");
        // Our GPD: same bytes fine, different bytes refused.
        let gpd = "WRONGTA_80_203.GPD";
        assert!(version3_precheck(v3, gpd, FileKind::Ours, &present(false, ours), &ours).is_ok());
        let err = version3_precheck(v3, gpd, FileKind::Ours, &present(false, other), &ours)
            .unwrap_err();
        // Only this project uses the name, so there is a safe way out.
        assert!(!err.contains("other drivers use"), "{err}");
        assert!(err.contains(r#"`del "C:\d\x64\3\WRONGTA_80_203.GPD"`"#), "{err}");
        assert!(err.contains("Another version of Wrongta"), "{err}");
    }

    #[test]
    fn a_leftover_gpd_is_named_and_can_be_deleted() {
        let refusal = |sha256| {
            let found = Found::Present {
                microsoft: false,
                signer: None,
                same_bytes: false,
                sha256,
            };
            match decide_placement(DIR, "WRONGTA_80_203.GPD", FileKind::Ours, &found, false) {
                Placement::Refuse(reason) => reason,
                other => panic!("{other:?}"),
            }
        };
        let unknown = refusal([7; 32]);
        assert!(unknown.contains("interrupted installation"), "{unknown}");
        assert!(unknown.contains(&format!(r#"`del "{DIR}\WRONGTA_80_203.GPD"`"#)), "{unknown}");
        let mut published = [0u8; 32];
        for (index, byte) in published.iter_mut().enumerate() {
            let hash = PUBLISHED_GPDS[2].sha256;
            *byte = u8::from_str_radix(&hash[2 * index..2 * index + 2], 16).unwrap();
        }
        let known = refusal(published);
        assert!(known.contains("(Wrongta 0.4.0)"), "{known}");
    }

    #[test]
    fn restore_only_changed_or_missing_files() {
        let (a, b, x) = ([1u8; 32], [2u8; 32], [9u8; 32]);
        let list = |items: &[(&str, Option<[u8; 32]>)]| -> Vec<(String, Option<[u8; 32]>)> {
            items.iter().map(|(n, h)| (n.to_string(), *h)).collect()
        };
        let before = list(&[("UNIDRV.DLL", Some(a)), ("UNIDRVUI.DLL", Some(b)), ("UNIRES.DLL", None)]);
        assert!(files_to_restore(&before, &before).is_empty());
        // A file that appeared (absent before) is not restored from a backup.
        let appeared = list(&[("UNIDRV.DLL", Some(a)), ("UNIDRVUI.DLL", Some(b)), ("UNIRES.DLL", Some(x))]);
        assert!(files_to_restore(&before, &appeared).is_empty());
        let changed = list(&[("unidrv.dll", Some(x)), ("UNIDRVUI.DLL", None), ("UNIRES.DLL", None)]);
        assert_eq!(files_to_restore(&before, &changed), ["UNIDRV.DLL", "UNIDRVUI.DLL"]);
        assert_eq!(files_to_restore(&before, &[]), ["UNIDRV.DLL", "UNIDRVUI.DLL"]);
    }

    #[test]
    fn an_unreadable_file_is_reported_but_never_rewritten() {
        let (a, b, x) = ([1u8; 32], [2u8; 32], [9u8; 32]);
        let name = str::to_string;
        let before = [(name("UNIDRV.DLL"), Some(a)), (name("UNIRES.DLL"), Some(b)), (name("G.GPD"), None)];
        let passed = [(name("UNIDRV.DLL"), a), (name("UNIRES.DLL"), b), (name("G.GPD"), x)];
        let locked = || FileNow::Unreadable("cannot check it".into());
        let now = [
            (name("UNIDRV.DLL"), locked()),
            (name("UNIRES.DLL"), FileNow::Hash(b)),
            (name("G.GPD"), locked()),
        ];
        let after = compare_after_add(&before, &now, &passed);
        assert!(after.restore.is_empty());
        assert_eq!(after.unreadable.len(), 2);
        assert_eq!(after.hashes, [(name("UNIDRV.DLL"), Some(a)), (name("UNIRES.DLL"), Some(b)), (name("G.GPD"), Some(x))]);
        // A real change next to an unreadable file is still restored.
        let now = [
            (name("UNIDRV.DLL"), locked()),
            (name("UNIRES.DLL"), FileNow::Hash(x)),
            (name("G.GPD"), FileNow::Hash(x)),
        ];
        assert_eq!(compare_after_add(&before, &now, &passed).restore, ["UNIRES.DLL"]);
    }

    #[test]
    fn files_deleted_with_the_driver_are_named() {
        let name = str::to_string;
        let before = [(name("A"), Some([1; 32])), (name("B"), Some([2; 32])), (name("C"), None)];
        let now = [
            (name("A"), FileNow::Absent),
            (name("B"), FileNow::Absent),
            (name("C"), FileNow::Absent),
        ];
        assert_eq!(deleted_with_driver(&before, &now, &[name("B")]), ["A"]);
        let kept = [(name("A"), FileNow::Hash([3; 32]))];
        assert!(deleted_with_driver(&before, &kept, &[]).is_empty());
    }

    #[test]
    fn existing_driver_names_match_without_case() {
        let registered = "rongta receipt 80mm";
        assert!(driver_name_matches(registered, "Rongta Receipt 80mm"));
        assert!(!driver_name_matches(registered, "Rongta Receipt 58mm"));
    }

    #[test]
    fn existing_driver_requires_the_exact_registration_and_files() {
        let folder = r"C:\Drivers\3";
        let path = |file: &str| format!("{folder}\\{file}");
        for plugin in [false, true] {
            let names = driver_file_names("WRONGTA.GPD", "WRONGTA.INI", plugin);
            let registered = DriverRegistration {
                version: 3,
                name: "Variant".into(),
                environment: "Windows x64".into(),
                driver: path(&names.driver),
                data: path(&names.data),
                config: path(&names.config),
                // The list as Windows 11 returns it.
                dependents: names
                    .dependents
                    .iter()
                    .filter(|n| ![&names.driver, &names.data, &names.config].contains(n))
                    .map(|n| path(n))
                    .collect(),
                monitor: None,
                datatype: Some("RAW".into()),
                help: Some(String::new()),
            };
            let expected: Vec<_> = names
                .files
                .iter()
                .filter(|(_, kind)| *kind == FileKind::Ours)
                .map(|(name, _)| (name.clone(), sha256(name.as_bytes())))
                .collect();
            let states: Vec<_> = names
                .files
                .iter()
                .map(|(name, kind)| {
                    let state = Version3State::Present {
                        microsoft: *kind == FileKind::MicrosoftUniDrv,
                        signer: None,
                        sha256: sha256(name.as_bytes()),
                    };
                    (name.clone(), Ok(state))
                })
                .collect();
            let check =
                |r: &DriverRegistration, files: &[(String, Result<Version3State, String>)]| {
                    existing_driver_problems(
                        r,
                        "Variant",
                        "Windows x64",
                        folder,
                        &names,
                        &expected,
                        files,
                    )
                };
            assert!(check(&registered, &states).is_empty());
            let mut mixed = registered.clone();
            mixed.driver.make_ascii_lowercase();
            mixed.config.make_ascii_lowercase();
            mixed.data.make_ascii_lowercase();
            mixed.dependents.reverse();
            for file in &mut mixed.dependents {
                file.make_ascii_lowercase();
            }
            assert!(check(&mixed, &states).is_empty());
            // The complete list, as the installer passes it, is accepted too.
            let mut complete = registered.clone();
            complete.dependents = names.dependents.iter().map(|n| path(n)).collect();
            assert!(check(&complete, &states).is_empty());
            complete.dependents.push(path(&names.driver));
            assert!(!check(&complete, &states).is_empty());

            let changes: &[fn(&mut DriverRegistration)] = &[
                |r| r.version = 4,
                |r| r.name.make_ascii_lowercase(),
                |r| r.environment = "Windows ARM64".into(),
                |r| r.driver = r.config.clone(),
                |r| r.data.clear(),
                |r| r.config = r.driver.clone(),
                |r| r.driver = r"C:\Drivers\UNIDRV.DLL".into(),
                |r| r.data = r"C:\Drivers\WRONGTA.GPD".into(),
                |r| r.config = r"C:\Drivers\UNIDRVUI.DLL".into(),
                |r| r.dependents[0] = r"C:\Drivers\UNIDRV.DLL".into(),
                |r| r.dependents.truncate(r.dependents.len() - 1),
                |r| r.dependents.push(r"C:\Drivers\3\extra.ini".into()),
                |r| r.dependents.push(r.dependents[0].clone()),
                |r| r.monitor = Some("Monitor".into()),
                |r| r.datatype = Some("EMF".into()),
                |r| r.datatype = None,
                |r| r.help = Some(r"C:\Drivers\3\UNIDRV.HLP".into()),
            ];
            for change in changes {
                let mut other = registered.clone();
                change(&mut other);
                assert!(!check(&other, &states).is_empty(), "{other:?}");
            }
            for (index, (name, kind)) in names.files.iter().enumerate() {
                let mut changed = states.clone();
                for state in [
                    Err("The file could not be read.".into()),
                    Err("The file is a reparse point.".into()),
                    Err("The owner is untrusted.".into()),
                    Err("The DACL permits untrusted writers.".into()),
                    Ok(Version3State::Absent),
                    Ok(Version3State::Present {
                        microsoft: false,
                        signer: None,
                        sha256: if *kind == FileKind::Ours {
                            [0; 32]
                        } else {
                            sha256(name.as_bytes())
                        },
                    }),
                ] {
                    changed[index].1 = state;
                    assert!(check(&registered, &changed)
                        .iter()
                        .any(|p| p.contains(name)));
                }
                changed[index].1 = Ok(Version3State::Present {
                    microsoft: true,
                    signer: None,
                    sha256: [1; 32],
                });
                assert_eq!(
                    check(&registered, &changed).is_empty(),
                    *kind == FileKind::MicrosoftUniDrv
                );
                let _ = changed.remove(index);
                assert!(!check(&registered, &changed).is_empty());
            }
            assert!(!existing_driver_problems(
                &registered,
                "Variant",
                "Windows x64",
                folder,
                &names,
                &[],
                &states,
            )
            .is_empty());
        }
    }

    #[test]
    fn unreadable_old_store_is_advisory() {
        let line = CheckLine::skipped("old store", "The store could not be read.");
        let (report, passed) = render_check_report(&[], &[line]);
        assert!(passed);
        assert!(report.contains("SKIPPED The store could not be read."));
    }

    #[test]
    fn monitor_and_datatype_read_back() {
        assert!(driver_settings_problems(None, Some("RAW")).is_empty());
        assert!(driver_settings_problems(Some(""), Some("raw")).is_empty());
        let p = driver_settings_problems(Some("RongtaUSB Printer Monitor"), Some("NT EMF 1.008"));
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("RongtaUSB Printer Monitor"));
        assert!(p[1].contains("NT EMF 1.008"));
        assert_eq!(driver_settings_problems(None, None).len(), 1);
    }

    #[test]
    fn highest_version_wins() {
        assert_eq!(pick_highest_version(&[]), None);
        assert_eq!(pick_highest_version(&[None, None]), Some(0));
        assert_eq!(pick_highest_version(&[Some(1), Some(3), Some(3), None]), Some(1));
        assert_eq!(pick_highest_version(&[None, Some(0)]), Some(1));
    }

    fn version_resource(padding: usize, ms: u32, ls: u32) -> Vec<u8> {
        let mut bytes = b"MZ junk before the resource".to_vec();
        bytes.extend([0x5C, 0x03, 0x34, 0x00, 0x00, 0x00]);
        for unit in "VS_VERSION_INFO".encode_utf16().chain([0]) {
            bytes.extend(unit.to_le_bytes());
        }
        bytes.extend(std::iter::repeat_n(0u8, padding));
        bytes.extend([0xBD, 0x04, 0xEF, 0xFE, 0x00, 0x00, 0x01, 0x00]);
        bytes.extend(ms.to_le_bytes());
        bytes.extend(ls.to_le_bytes());
        bytes.extend([0u8; 36]);
        bytes
    }

    #[test]
    fn file_version_from_the_version_resource() {
        for padding in 0..4 {
            let bytes = version_resource(padding, (10 << 16) | 0, (26100 << 16) | 1);
            let version = pe_file_version(&bytes);
            assert_eq!(version_text(version), "10.0.26100.1", "padding {padding}");
        }
        assert_eq!(pe_file_version(&version_resource(4, 1, 2)), None);
        assert_eq!(pe_file_version(b"no resource"), None);
        // The key as ordinary text before and after the real resource.
        let key = |filler: usize| -> Vec<u8> {
            "VS_VERSION_INFO\0"
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .chain(std::iter::repeat_n(b'x', filler))
                .collect()
        };
        let mut decoys = key(16);
        decoys.extend(version_resource(0, 10 << 16, 1));
        decoys.extend(key(1));
        assert_eq!(version_text(pe_file_version(&decoys)), "10.0.0.1");
        assert_eq!(pe_file_version(&key(1)), None);
        let mut cut = version_resource(0, 1, 2);
        cut.truncate(cut.len() - 40);
        assert_eq!(pe_file_version(&cut), None);
        assert_eq!(version_text(None), "unknown version");
    }

    #[test]
    fn folder_membership() {
        let v3 = "C:\\Windows\\System32\\spool\\DRIVERS\\x64\\3";
        assert!(is_in_folder("C:\\WINDOWS\\system32\\spool\\drivers\\x64\\3\\UNIDRV.DLL", v3));
        assert!(is_in_folder(&format!("{v3}\\x.dll"), &format!("{v3}\\")));
        assert!(!is_in_folder(&format!("{DIR}\\UNIDRV.DLL"), v3));
        assert!(!is_in_folder(&format!("{v3}\\sub\\UNIDRV.DLL"), v3));
        assert!(!is_in_folder("UNIDRV.DLL", v3));
        assert!(!is_in_folder(&format!("{v3}\\"), v3));
    }

    #[test]
    fn registered_files_to_verify() {
        let files = files_to_verify(
            "C:\\s\\3\\UNIDRV.DLL",
            "C:\\s\\3\\UNIDRVUI.DLL",
            &[
                "C:\\s\\3\\unidrv.dll".to_string(),
                "C:\\s\\3\\UNIRES.DLL".to_string(),
                "C:\\s\\3\\WRONGTA_80_203.GPD".to_string(),
            ],
        );
        assert_eq!(
            files,
            ["C:\\s\\3\\UNIDRV.DLL", "C:\\s\\3\\UNIDRVUI.DLL", "C:\\s\\3\\UNIRES.DLL"]
        );
    }

    fn hashes(list: [Option<[u8; 32]>; 4]) -> Vec<(String, Option<[u8; 32]>)> {
        UNIDRV_FILES
            .iter()
            .zip(list)
            .map(|(name, hash)| (name.to_string(), hash))
            .collect()
    }

    fn good(path: &str) -> RegisteredFile {
        RegisteredFile {
            path: path.to_string(),
            in_version3: true,
            microsoft: true,
            ours: false,
            signer: Some(MICROSOFT_SIGNER.to_string()),
        }
    }

    #[test]
    fn after_add_verdict() {
        let (a, b, c, d, x) = ([1u8; 32], [2u8; 32], [3u8; 32], [4u8; 32], [9u8; 32]);
        let files = [good("3\\UNIDRV.DLL"), good("3\\UNIDRVUI.DLL")];
        let passed: Vec<(String, [u8; 32])> = UNIDRV_FILES
            .iter()
            .zip([a, b, c, d])
            .map(|(n, h)| (n.to_string(), h))
            .collect();
        let before = hashes([Some(a), Some(b), Some(c), Some(d)]);
        // Unchanged: fine.
        assert!(after_add_problems(&files, &before, &before, &passed).is_empty());
        // Missing before: must now be the file we passed.
        let empty = hashes([None, None, None, None]);
        assert!(after_add_problems(&files, &empty, &before, &passed).is_empty());
        let wrong = after_add_problems(&files, &empty, &hashes([Some(x), Some(b), Some(c), Some(d)]), &passed);
        assert_eq!(wrong.len(), 1, "{wrong:?}");
        assert!(wrong[0].contains("UNIDRV.DLL"));
        // Changed (a leftover downgraded the shared copy).
        let changed = after_add_problems(&files, &before, &hashes([Some(a), Some(x), Some(c), Some(d)]), &passed);
        assert_eq!(changed.len(), 1, "{changed:?}");
        assert!(changed[0].contains("UNIDRVUI.DLL"));
        // Gone.
        let gone = after_add_problems(&files, &before, &hashes([Some(a), Some(b), None, Some(d)]), &passed);
        assert!(gone[0].contains("missing"), "{gone:?}");
        // Outside the version-3 folder, or not Microsoft's.
        let mut outside = good("x64\\UNIDRV.DLL");
        outside.in_version3 = false;
        let mut rongta = good("3\\UNIRES.DLL");
        rongta.microsoft = false;
        rongta.signer = Some("Rongta Technology".into());
        let problems = after_add_problems(&[outside, rongta], &before, &before, &passed);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].contains("outside"));
        assert!(problems[1].contains("Rongta Technology"));
        // Our plug-in by hash is fine.
        let mut plugin = good("3\\wrongta_ui.dll");
        plugin.microsoft = false;
        plugin.ours = true;
        assert!(after_add_problems(&[plugin], &before, &before, &passed).is_empty());
    }
}
