//! Who may own or write a security-relevant object that this project reads
//! from as an administrator or as SYSTEM: SYSTEM, the Administrators group
//! and TrustedInstaller. The one copy of this rule for the installer's
//! payload files (rongta-driver) and the registry keys (this crate). Kept
//! free of Win32 calls so it is unit-tested on the host.

/// `LocalSystem`.
const SID_SYSTEM: &str = "S-1-5-18";
/// `BUILTIN\Administrators`.
const SID_ADMINISTRATORS: &str = "S-1-5-32-544";
/// `NT SERVICE\TrustedInstaller`.
const SID_TRUSTED_INSTALLER: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

/// True for SYSTEM, the Administrators group and TrustedInstaller.
pub fn is_trusted_sid(sid: &str) -> bool {
    [SID_SYSTEM, SID_ADMINISTRATORS, SID_TRUSTED_INSTALLER]
        .iter()
        .any(|trusted| trusted.eq_ignore_ascii_case(sid))
}

/// `ACCESS_ALLOWED_ACE_TYPE`.
pub const ACE_ACCESS_ALLOWED: u8 = 0;
/// `ACCESS_ALLOWED_OBJECT_ACE_TYPE`.
pub const ACE_ACCESS_ALLOWED_OBJECT: u8 = 5;
/// `ACCESS_ALLOWED_CALLBACK_ACE_TYPE`.
pub const ACE_ACCESS_ALLOWED_CALLBACK: u8 = 9;
/// `ACCESS_ALLOWED_CALLBACK_OBJECT_ACE_TYPE`.
pub const ACE_ACCESS_ALLOWED_CALLBACK_OBJECT: u8 = 11;
/// `INHERIT_ONLY_ACE`: the ACE does not apply to the object itself.
pub const ACE_INHERIT_ONLY: u8 = 0x08;

/// File and folder rights that let a holder replace or add files, or change
/// the object's security: `FILE_WRITE_DATA`/`FILE_ADD_FILE`,
/// `FILE_APPEND_DATA`/`FILE_ADD_SUBDIRECTORY`, `FILE_DELETE_CHILD`,
/// `DELETE`, `WRITE_DAC`, `WRITE_OWNER`, `GENERIC_WRITE`, `GENERIC_ALL`.
///
/// `FILE_WRITE_ATTRIBUTES` (0x100) and `FILE_WRITE_EA` (0x10) are left out:
/// their holder cannot change what a file contains, but could turn an empty
/// folder into a junction. The same constant is used for the spooler's
/// folders, and which of them grant these rights on real Windows systems has
/// to be known first, or an installation that works would be refused.
pub const FILE_WRITE_RIGHTS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0040
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x4000_0000
    | 0x1000_0000;

/// True when an allow ACE of `ace_size` bytes holds a whole SID whose
/// `SubAuthorityCount` is `sub_authorities`: 4 bytes of header, 4 of mask,
/// 8 of SID header and 4 per sub-authority. Callers read the count byte
/// only when `ace_size >= 16`.
pub fn allow_ace_sid_fits(ace_size: u16, sub_authorities: u8) -> bool {
    ace_size >= 16 && 16 + 4 * usize::from(sub_authorities) <= usize::from(ace_size)
}

/// Registry key rights that let a holder change the key or its values:
/// `KEY_SET_VALUE`, `KEY_CREATE_SUB_KEY`, `KEY_CREATE_LINK`, `DELETE`,
/// `WRITE_DAC`, `WRITE_OWNER`, `GENERIC_WRITE`, `GENERIC_ALL`.
pub const KEY_WRITE_RIGHTS: u32 = 0x0000_0002
    | 0x0000_0004
    | 0x0000_0020
    | 0x0001_0000
    | 0x0004_0000
    | 0x0008_0000
    | 0x4000_0000
    | 0x1000_0000;

/// True when an ACE lets someone other than a trusted account
/// ([`is_trusted_sid`]) use any of `write_rights` on the object.
///
/// `sid` is the string SID of a plain allow ACE, `None` when it could not be
/// read. Deny ACEs (types 1, 6, 10, 12), the SYSTEM_* ACEs (audit, alarm,
/// mandatory label, resource attribute, scoped policy, process trust label,
/// access filter) and inherit-only ACEs never make an object less safe.
/// Every other type that carries such rights counts as an untrusted grant,
/// also a type this code does not know (fail closed).
pub fn ace_grants_untrusted_write(
    ace_type: u8,
    ace_flags: u8,
    mask: u32,
    sid: Option<&str>,
    write_rights: u32,
) -> bool {
    if ace_flags & ACE_INHERIT_ONLY != 0 || mask & write_rights == 0 {
        return false;
    }
    match ace_type {
        ACE_ACCESS_ALLOWED => !sid.is_some_and(is_trusted_sid),
        // ACCESS_DENIED, ACCESS_DENIED_OBJECT, ACCESS_DENIED_CALLBACK,
        // ACCESS_DENIED_CALLBACK_OBJECT: they only take rights away.
        0x01 | 0x06 | 0x0A | 0x0C => false,
        // SYSTEM_AUDIT/ALARM (and their object and callback forms),
        // SYSTEM_MANDATORY_LABEL, SYSTEM_RESOURCE_ATTRIBUTE,
        // SYSTEM_SCOPED_POLICY_ID, SYSTEM_PROCESS_TRUST_LABEL,
        // SYSTEM_ACCESS_FILTER: they grant nothing.
        0x02 | 0x03 | 0x07 | 0x08 | 0x0D..=0x15 => false,
        // Object, callback and compound allow ACEs, and unknown types.
        _ => true,
    }
}

/// [`ace_grants_untrusted_write`], except that a plain allow ACE for one of
/// `also_allowed` (SID strings, for example the Print Spooler's service
/// SIDs on the spooler's driver folders) is accepted too.
pub fn ace_grants_write_outside(
    ace_type: u8,
    ace_flags: u8,
    mask: u32,
    sid: Option<&str>,
    write_rights: u32,
    also_allowed: &[String],
) -> bool {
    if ace_type == ACE_ACCESS_ALLOWED
        && sid.is_some_and(|sid| also_allowed.iter().any(|a| a.eq_ignore_ascii_case(sid)))
    {
        return false;
    }
    ace_grants_untrusted_write(ace_type, ace_flags, mask, sid, write_rights)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_writers_are_allowed_only_by_exact_sid() {
        let spooler = vec!["S-1-5-99-1-2-3".to_string()];
        let full = FILE_WRITE_RIGHTS;
        assert!(!ace_grants_write_outside(ACE_ACCESS_ALLOWED, 0, full, Some("s-1-5-99-1-2-3"), full, &spooler));
        assert!(ace_grants_write_outside(ACE_ACCESS_ALLOWED, 0, full, Some("S-1-5-32-545"), full, &spooler));
        assert!(!ace_grants_write_outside(ACE_ACCESS_ALLOWED, 0, full, Some("S-1-5-18"), full, &spooler));
        // An unknown ACE type with the allowed SID still fails closed.
        assert!(ace_grants_write_outside(0x7F, 0, full, Some("S-1-5-99-1-2-3"), full, &spooler));
        assert!(ace_grants_write_outside(ACE_ACCESS_ALLOWED, 0, full, None, full, &spooler));
        assert!(ace_grants_write_outside(ACE_ACCESS_ALLOWED, 0, full, Some("S-1-5-99-1-2-3"), full, &[]));
    }

    const USERS: &str = "S-1-5-32-545";
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_ALL_ACCESS: u32 = 0x000F_003F;

    #[test]
    fn trusted_accounts() {
        assert!(is_trusted_sid(SID_SYSTEM));
        assert!(is_trusted_sid(SID_ADMINISTRATORS));
        assert!(is_trusted_sid(&SID_TRUSTED_INSTALLER.to_ascii_lowercase()));
        assert!(!is_trusted_sid(USERS));
        assert!(!is_trusted_sid("S-1-5-21-1-2-3-1001"));
        assert!(!is_trusted_sid(""));
    }

    #[test]
    fn unknown_and_compound_ace_types_fail_closed() {
        let w = KEY_WRITE_RIGHTS;
        // ACCESS_ALLOWED_COMPOUND_ACE_TYPE and an unknown type.
        assert!(ace_grants_untrusted_write(0x04, 0, 0x2, Some(SID_SYSTEM), w));
        assert!(ace_grants_untrusted_write(0x20, 0, 0x2, None, w));
        assert!(ace_grants_untrusted_write(0xFF, 0, 0x1000_0000, None, FILE_WRITE_RIGHTS));
        for deny in [0x01, 0x06, 0x0A, 0x0C] {
            assert!(!ace_grants_untrusted_write(deny, 0, KEY_ALL_ACCESS, None, w), "{deny}");
        }
        for system in [0x02, 0x03, 0x07, 0x08, 0x0D, 0x11, 0x12, 0x15] {
            assert!(!ace_grants_untrusted_write(system, 0, KEY_ALL_ACCESS, None, w), "{system}");
        }
        // Still no write right: nothing to grant.
        assert!(!ace_grants_untrusted_write(0x20, 0, KEY_READ, None, w));
    }

    #[test]
    fn file_write_grants() {
        let w = FILE_WRITE_RIGHTS;
        let user = "S-1-5-21-1-2-3-1001";
        // Unpacked by the user into Downloads: the user has full control.
        assert!(ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0, 0x001F_01FF, Some(user), w));
        // Folder below C:\ : Authenticated Users may modify.
        assert!(ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0x10, 0x0013_01BF, Some("S-1-5-11"), w));
        // Read and execute only.
        assert!(!ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0, 0x0012_00A9, Some(USERS), w));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            0x001F_01FF,
            Some(SID_ADMINISTRATORS),
            w
        ));
    }

    #[test]
    fn allow_ace_sizes() {
        // S-1-5-18: one sub-authority, 20 bytes.
        assert!(allow_ace_sid_fits(20, 1));
        assert!(!allow_ace_sid_fits(19, 1));
        // A domain user SID has five sub-authorities: 36 bytes.
        assert!(allow_ace_sid_fits(36, 5));
        assert!(!allow_ace_sid_fits(35, 5));
        assert!(!allow_ace_sid_fits(12, 0));
        assert!(allow_ace_sid_fits(16, 0));
    }

    #[test]
    fn key_write_grants() {
        let w = KEY_WRITE_RIGHTS;
        assert!(!ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0, KEY_READ, Some(USERS), w));
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            0,
            KEY_ALL_ACCESS,
            Some(SID_ADMINISTRATORS),
            w
        ));
        assert!(ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0, 0x2, Some(USERS), w));
        assert!(ace_grants_untrusted_write(ACE_ACCESS_ALLOWED, 0, KEY_ALL_ACCESS, None, w));
        assert!(ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED_CALLBACK,
            0,
            0x2,
            Some(SID_SYSTEM),
            w
        ));
        // CREATOR OWNER, inherit only.
        assert!(!ace_grants_untrusted_write(
            ACE_ACCESS_ALLOWED,
            ACE_INHERIT_ONLY | 0x02,
            KEY_ALL_ACCESS,
            Some("S-1-3-0"),
            w
        ));
        // Deny ACE.
        assert!(!ace_grants_untrusted_write(1, 0, KEY_ALL_ACCESS, Some(USERS), w));
    }
}
