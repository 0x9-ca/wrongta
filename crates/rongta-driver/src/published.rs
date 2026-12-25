//! The driver files of published versions, by hash.
//!
//! The installer never replaces a driver, so a PC keeps the GPD of the version
//! that first set it up. With these hashes a later version can tell such a
//! driver from a file that somebody changed, name its version and keep it.

use crate::driver_files::hex;

/// One generated GPD as a release installed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishedGpd {
    pub file_name: &'static str,
    /// The first Wrongta version with exactly this file.
    pub since: &'static str,
    /// Lower-case hex.
    pub sha256: &'static str,
}

/// Every GPD that a release has installed and that a later version may keep.
///
/// When a GPD changes, add the new hash with the version that will publish it
/// and leave the old entries in place. Without its old hash, a driver counts as
/// changed by somebody, and the next `install` stops on that PC.
///
/// The GPDs of 0.2.0 and 0.3.0 are left out on purpose. They have no InputBin
/// feature, and without it Windows 11 26H2 cannot create a queue (error 1003).
/// [`is_early_gpd_name`] recognises those drivers.
pub const PUBLISHED_GPDS: &[PublishedGpd] = &[
    PublishedGpd {
        file_name: "WRONGTA_58_203.GPD",
        since: "0.4.0",
        sha256: "ab44a097867336ee7cb46559cb2873f11e78ad4339af6d6091051a2ccc4da8b7",
    },
    PublishedGpd {
        file_name: "WRONGTA_76_203.GPD",
        since: "0.4.0",
        sha256: "05b576e5882b0096c97f884609f5222a696a0c4ada7ebb0903c66fb3304aef78",
    },
    PublishedGpd {
        file_name: "WRONGTA_80_203.GPD",
        since: "0.4.0",
        sha256: "a0d9c6cb87a99ab67a3f8ff0da28c0f6ad30c5dd5e3841aa12ad388a31fd5b14",
    },
    PublishedGpd {
        file_name: "WRONGTA_80_180.GPD",
        since: "0.4.0",
        sha256: "954c63db2a1c611e36b39fe772a34961ebc1bc41fd79dea47ccd4677fac262d0",
    },
];

/// The version that first published `file_name` with these contents.
pub fn published_since(
    table: &[PublishedGpd],
    file_name: &str,
    sha256: &[u8; 32],
) -> Option<&'static str> {
    let hash = hex(sha256);
    table
        .iter()
        .find(|gpd| gpd.file_name.eq_ignore_ascii_case(file_name) && gpd.sha256 == hash)
        .map(|gpd| gpd.since)
}

/// True when `registered` is the name that 0.2.0 and 0.3.0 gave to the GPD now
/// called `current` (`RONGTA_80_203.GPD` for `WRONGTA_80_203.GPD`).
pub fn is_early_gpd_name(registered: &str, current: &str) -> bool {
    current
        .strip_prefix('W')
        .is_some_and(|early| early.eq_ignore_ascii_case(registered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver_files::sha256;
    use crate::gpd::{generate_gpd, GpdConfig};
    use crate::models::DRIVER_VARIANTS;

    /// The GPD is generated from the settings table, so a label edited for the
    /// GUI also changes the driver. The installer never replaces an installed
    /// driver, so such a change has a price that no other test shows.
    #[test]
    fn the_generated_gpds_are_byte_identical_to_the_published_ones() {
        let changed: Vec<String> = DRIVER_VARIANTS
            .iter()
            .map(GpdConfig::for_variant)
            .filter_map(|config| {
                let (name, hash) = (config.file_name(), sha256(generate_gpd(&config).as_bytes()));
                published_since(PUBLISHED_GPDS, &name, &hash)
                    .is_none()
                    .then(|| format!("{name} is now {}", hex(&hash)))
            })
            .collect();
        assert!(
            changed.is_empty(),
            "The generated GPDs differ from every published one: {}.\n\
             Every PC that has the published driver keeps the old GPD, because Windows removes \
             a driver only when no queue uses it, and deleting the queues loses their names, \
             sharing, permissions and settings. An installer from before this change refuses \
             the new driver, so going back to an older version costs the queues too.\n\
             A changed label, default, option or command in rongta-settings SETTING_DEFS is \
             enough to cause this. Undo it if you can. If the change is worth the cost, add the \
             new hashes to PUBLISHED_GPDS, keep the old entries and describe the upgrade in \
             docs/windows-integration.md, \"Upgrading from v0.4.0\".",
            changed.join(", ")
        );
    }

    /// The review of an installed driver compares the INI with this version's
    /// bytes and knows no older ones, so a change stops the next install on
    /// every PC whose driver has the UI plug-in.
    #[test]
    fn the_ui_plugin_ini_is_unchanged() {
        assert_eq!(
            hex(&sha256(crate::gpd::generate_ini().as_bytes())),
            "2f7d4d86b509d1289c2840cb4065a50b2b269b331bb3e1469acf12d1b8cf47d7",
            "Undo the change to generate_ini, or make review_driver accept the old INI first."
        );
    }

    #[test]
    fn every_entry_is_a_file_this_project_generates() {
        for gpd in PUBLISHED_GPDS {
            assert_eq!(gpd.sha256.len(), 64, "{gpd:?}");
            assert!(
                gpd.sha256
                    .chars()
                    .all(|c| matches!(c, '0'..='9' | 'a'..='f')),
                "{gpd:?}"
            );
            assert!(
                DRIVER_VARIANTS
                    .iter()
                    .any(|v| GpdConfig::for_variant(v).file_name() == gpd.file_name),
                "{gpd:?}"
            );
        }
    }

    #[test]
    fn a_hash_belongs_to_one_file_name() {
        let config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        let hash = sha256(generate_gpd(&config).as_bytes());
        let since = |name: &str| published_since(PUBLISHED_GPDS, name, &hash);
        assert_eq!(since("WRONGTA_80_203.GPD"), Some("0.4.0"));
        assert_eq!(since("wrongta_80_203.gpd"), Some("0.4.0"));
        assert_eq!(since("WRONGTA_58_203.GPD"), None);
        assert_eq!(
            published_since(PUBLISHED_GPDS, "WRONGTA_80_203.GPD", &[0; 32]),
            None
        );
    }

    #[test]
    fn early_drivers_are_known_by_their_file_name() {
        assert!(is_early_gpd_name("RONGTA_80_203.GPD", "WRONGTA_80_203.GPD"));
        assert!(is_early_gpd_name("rongta_80_203.gpd", "WRONGTA_80_203.GPD"));
        assert!(!is_early_gpd_name(
            "RONGTA_58_203.GPD",
            "WRONGTA_80_203.GPD"
        ));
        assert!(!is_early_gpd_name(
            "WRONGTA_80_203.GPD",
            "WRONGTA_80_203.GPD"
        ));
    }
}
