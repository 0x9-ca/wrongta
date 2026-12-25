//! Security identifiers (SIDs) the installer knows by value: the Print
//! Spooler's own accounts and names for the ones that appear in messages.

/// `NT SERVICE\Spooler`. A service SID is `S-1-5-80` and the SHA-1 of the
/// service name, so it is the same on every PC.
const SPOOLER: &str = "S-1-5-80-3951239711-1671533544-1416304335-3763227691-3930497994";

/// `RESTRICTED SERVICES\PrintSpoolerService`.
const PRINT_SPOOLER_SERVICE: &str =
    "S-1-5-99-216390572-1995538116-3857911515-2404958512-2623887229";

/// The Print Spooler's SIDs: those Windows resolved by name and any it did
/// not. Without them the spooler would count as an untrusted account with
/// write access to its own driver folder.
pub fn with_spooler_sids(mut resolved: Vec<String>) -> Vec<String> {
    for known in [SPOOLER, PRINT_SPOOLER_SERVICE] {
        if !resolved.iter().any(|sid| sid.eq_ignore_ascii_case(known)) {
            resolved.push(known.to_string());
        }
    }
    resolved
}

/// `sid` with a name in words, where it is a well-known one. Windows shows
/// these accounts under translated names, so none is looked up.
pub fn describe_sid(sid: &str) -> String {
    let name = match sid.to_ascii_uppercase().as_str() {
        "S-1-1-0" => "Everyone",
        "S-1-3-0" => "the creator of each file",
        "S-1-5-4" => "every interactive user",
        "S-1-5-11" => "Authenticated Users",
        "S-1-5-19" => "Local Service",
        "S-1-5-20" => "Network Service",
        "S-1-5-32-545" => "Users",
        "S-1-5-32-547" => "Power Users",
        "S-1-5-32-550" => "Print Operators",
        "S-1-15-2-1" => "all app packages",
        SPOOLER | PRINT_SPOOLER_SERVICE => "the Print Spooler",
        other if other.starts_with("S-1-5-21-") => "a user or group account",
        other if other.starts_with("S-1-5-80-") => "a Windows service",
        _ => return sid.to_string(),
    };
    format!("{name} ({sid})")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-1 (FIPS 180-4), only to check the constants above.
    fn sha1(data: &[u8]) -> [u32; 5] {
        let mut message = data.to_vec();
        message.push(0x80);
        while message.len() % 64 != 56 {
            message.push(0);
        }
        message.extend((data.len() as u64 * 8).to_be_bytes());
        let mut h = [
            0x67452301u32,
            0xEFCDAB89,
            0x98BADCFE,
            0x10325476,
            0xC3D2E1F0,
        ];
        for block in message.chunks(64) {
            let mut w: Vec<u32> = block
                .chunks(4)
                .map(|c| u32::from_be_bytes([c[0], c[1], c[2], c[3]]))
                .collect();
            for i in 16..80 {
                w.push((w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1));
            }
            let [mut a, mut b, mut c, mut d, mut e] = h;
            for (i, word) in w.iter().enumerate() {
                let (f, k) = match i / 20 {
                    0 => ((b & c) | (!b & d), 0x5A827999),
                    1 => (b ^ c ^ d, 0x6ED9EBA1),
                    2 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                    _ => (b ^ c ^ d, 0xCA62C1D6),
                };
                let next = a
                    .rotate_left(5)
                    .wrapping_add(f)
                    .wrapping_add(e)
                    .wrapping_add(k)
                    .wrapping_add(*word);
                (e, d, c, b, a) = (d, c, b.rotate_left(30), a, next);
            }
            for (state, value) in h.iter_mut().zip([a, b, c, d, e]) {
                *state = state.wrapping_add(value);
            }
        }
        h
    }

    fn sid_of(prefix: &str, name: &str) -> String {
        let bytes: Vec<u8> = name
            .to_uppercase()
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        sha1(&bytes).iter().fold(prefix.to_string(), |sid, part| {
            format!("{sid}-{}", part.swap_bytes())
        })
    }

    #[test]
    fn service_sids_follow_from_the_service_names() {
        // The published SID of TrustedInstaller confirms the calculation.
        assert_eq!(
            sid_of("S-1-5-80", "TrustedInstaller"),
            "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464"
        );
        assert_eq!(sid_of("S-1-5-80", "Spooler"), SPOOLER);
        assert_eq!(
            sid_of("S-1-5-99", "PrintSpoolerService"),
            PRINT_SPOOLER_SERVICE
        );
    }

    #[test]
    fn missing_spooler_sids_are_added_once() {
        let both = [SPOOLER.to_string(), PRINT_SPOOLER_SERVICE.to_string()];
        assert_eq!(with_spooler_sids(Vec::new()), both);
        assert_eq!(with_spooler_sids(both.to_vec()), both);
        let lower = vec![SPOOLER.to_ascii_lowercase()];
        assert_eq!(with_spooler_sids(lower).len(), 2);
    }

    #[test]
    fn accounts_are_named_in_words() {
        assert_eq!(describe_sid("S-1-5-32-545"), "Users (S-1-5-32-545)");
        assert!(describe_sid(SPOOLER).starts_with("the Print Spooler ("));
        assert!(describe_sid("S-1-5-21-1-2-3-1001").starts_with("a user or group account ("));
        assert_eq!(describe_sid("S-1-16-0"), "S-1-16-0");
    }
}
