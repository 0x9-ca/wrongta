//! Text for QR codes that make a phone do something: join a Wi-Fi network,
//! open a page, start a call or save a contact.
//!
//! The functions check their input and escape it, so that a password with a
//! semicolon still works. The result goes to [`crate::EscPos::qr`]; whether
//! it fits the paper is answered by [`crate::qr::modules`]. The Wi-Fi and SMS
//! forms are those of the ZXing project, which phones have adopted; `mailto`
//! is RFC 6068, `tel` RFC 3966 and the contact vCard 3.0 (RFC 2426).
//!
//! Characters outside ASCII are written as UTF-8. Phones recognise that, but
//! the QR standard does not promise it.

use std::fmt;

/// Input that would give a code that does not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentError {
    /// The field that is wrong, for example "password".
    pub field: &'static str,
    pub reason: &'static str,
}

impl fmt::Display for ContentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.field, self.reason)
    }
}

impl std::error::Error for ContentError {}

fn check(ok: bool, field: &'static str, reason: &'static str) -> Result<(), ContentError> {
    if ok {
        Ok(())
    } else {
        Err(ContentError { field, reason })
    }
}

/// Text that has to stay on one line.
fn check_line(text: &str, field: &'static str) -> Result<(), ContentError> {
    check(
        !text.chars().any(char::is_control),
        field,
        "line breaks and control characters are not allowed",
    )
}

/// Encryption of a Wi-Fi network, with its password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiSecurity<'a> {
    /// No password.
    Open,
    /// WPA, WPA2 or WPA3 with a password.
    Wpa(&'a str),
    /// The outdated WEP.
    Wep(&'a str),
}

/// Join a Wi-Fi network. `hidden` is for networks that do not announce their
/// name.
///
/// The code contains the password in plain text. Callers that log what they
/// print should leave this out.
///
/// ZXing's description wants quotes around a name such as `ABCD`, which its
/// own old app would read as hexadecimal. They are left out: Android's settings
/// take them as part of the name and write none in the codes they show.
///
/// ```
/// use rongta_escpos::qr_content::{wifi, WifiSecurity};
/// let text = wifi("Caf\u{e9}; Guests", WifiSecurity::Wpa("espresso:1"), false).unwrap();
/// assert_eq!(text, r"WIFI:T:WPA;S:Café\; Guests;P:espresso\:1;;");
/// ```
pub fn wifi(ssid: &str, security: WifiSecurity<'_>, hidden: bool) -> Result<String, ContentError> {
    check(!ssid.is_empty(), "network name", "it is empty")?;
    check(
        ssid.len() <= 32,
        "network name",
        "it is longer than 32 bytes",
    )?;
    check_line(ssid, "network name")?;
    let (kind, password) = match security {
        WifiSecurity::Open => ("nopass", ""),
        WifiSecurity::Wpa(p) => {
            let key = p.len() == 64 && is_hex(p);
            check(
                key || (8..=63).contains(&p.len()),
                "password",
                "a WPA password has 8 to 63 characters",
            )?;
            ("WPA", p)
        }
        WifiSecurity::Wep(p) => {
            let key = matches!(p.len(), 10 | 26 | 32) && is_hex(p);
            check(
                key || matches!(p.len(), 5 | 13 | 16),
                "password",
                "a WEP password has 5, 13 or 16 characters or 10, 26 or 32 hexadecimal digits",
            )?;
            ("WEP", p)
        }
    };
    check(
        password.bytes().all(|b| (b' '..=b'~').contains(&b)),
        "password",
        "only letters without accents, digits, spaces and ASCII signs are allowed",
    )?;
    let mut out = format!("WIFI:T:{kind};S:{};", wifi_escape(ssid));
    if !password.is_empty() {
        out.push_str(&format!("P:{};", wifi_escape(password)));
    }
    if hidden {
        out.push_str("H:true;");
    }
    out.push(';');
    Ok(out)
}

fn is_hex(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Whether printer data or text has the password of a Wi-Fi network, so that
/// it must not be shown or logged without being asked for. The password
/// follows the start of such a code in plain text, and phones take it in any
/// case.
pub fn holds_password(data: &[u8]) -> bool {
    const START: &[u8] = b"WIFI:";
    let mut parts = data.windows(START.len());
    parts.any(|part| part.eq_ignore_ascii_case(START))
}

fn wifi_escape(text: &str) -> String {
    escape(text, &['\\', ';', ',', ':', '"'])
}

/// Put a backslash before each of `special`.
fn escape(text: &str, special: &[char]) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if special.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Open a web page. Only `http://` and `https://` addresses are accepted, so
/// a missing scheme is noticed here and not by a phone that shows the text.
///
/// Spaces and characters outside ASCII are percent-encoded after the host
/// name. A host name with such characters must be given in its `xn--` form.
pub fn url(address: &str) -> Result<String, ContentError> {
    let address = address.trim();
    check_line(address, "web address")?;
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|s| {
            address
                .get(..s.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(s))
        })
        .ok_or(ContentError {
            field: "web address",
            reason: "it must start with https:// or http://",
        })?;
    let rest = &address[scheme.len()..];
    let (host, path) = rest.split_at(rest.find(['/', '?', '#']).unwrap_or(rest.len()));
    check(
        host.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~:[]@%".contains(&b)),
        "web address",
        "the host name has a character that is not allowed there",
    )?;
    check(
        host.bytes().any(|b| b.is_ascii_alphanumeric()),
        "web address",
        "the host name is missing",
    )?;
    let path = percent_encode(path, |b| {
        b.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&b)
    });
    Ok(format!("{scheme}{host}{path}"))
}

/// Percent-encode all bytes for which `keep` is false.
fn percent_encode(text: &str, keep: impl Fn(u8) -> bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if keep(b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Digits of a phone number with an optional leading `+`.
fn phone_number(number: &str) -> Result<String, ContentError> {
    const FIELD: &str = "phone number";
    let number = number.trim();
    let plus = number.starts_with('+');
    check(
        !(plus && number.contains("(0)")),
        FIELD,
        "leave out the (0) after the country code",
    )?;
    let mut out = String::new();
    if plus {
        out.push('+');
    }
    for c in number[usize::from(plus)..].chars() {
        match c {
            '0'..='9' => out.push(c),
            ' ' | '\u{a0}' | '-' | '.' | '/' | '(' | ')' => {}
            // Codes such as *21* change settings of the phone.
            _ => return Err(error(FIELD, "only digits and a leading + are allowed")),
        }
    }
    let digits = out.len() - usize::from(plus);
    check((3..=15).contains(&digits), FIELD, "it needs 3 to 15 digits")?;
    Ok(out)
}

fn error(field: &'static str, reason: &'static str) -> ContentError {
    ContentError { field, reason }
}

/// Call a phone number. Spaces, dashes, dots, slashes and brackets are
/// removed.
pub fn phone(number: &str) -> Result<String, ContentError> {
    Ok(format!("tel:{}", phone_number(number)?))
}

/// Write a text message. `text` may be empty.
pub fn sms(number: &str, text: &str) -> Result<String, ContentError> {
    Ok(format!("SMSTO:{}:{text}", phone_number(number)?))
}

/// Check an e-mail address as far as it can be done without sending to it.
fn check_email(address: &str) -> Result<(), ContentError> {
    let valid = address.rsplit_once('@').is_some_and(|(name, host)| {
        !name.is_empty()
            && !name.contains('@')
            && !host.is_empty()
            && !address.contains(|c: char| c.is_whitespace() || c.is_control() || c == ',')
    });
    check(
        valid,
        "e-mail address",
        "it must have the form name@example.com",
    )
}

/// Write an e-mail. `subject` and `body` may be empty.
pub fn email(address: &str, subject: &str, body: &str) -> Result<String, ContentError> {
    let address = address.trim();
    check_email(address)?;
    check_line(subject, "subject")?;
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~".contains(&b);
    let mut out = format!(
        "mailto:{}",
        percent_encode(address, |b| plain(b) || b == b'@' || b == b'+')
    );
    // RFC 6068: line breaks in the body are written as CR LF.
    let body = body.replace("\r\n", "\n").replace('\n', "\r\n");
    let fields = [("subject", subject), ("body", &body)];
    for (i, (name, value)) in fields.iter().filter(|(_, v)| !v.is_empty()).enumerate() {
        out.push(if i == 0 { '?' } else { '&' });
        out.push_str(&format!("{name}={}", percent_encode(value, plain)));
    }
    Ok(out)
}

/// A contact for the phone's address book. Empty fields are left out; one of
/// the names or the organization is needed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contact<'a> {
    pub given_name: &'a str,
    pub family_name: &'a str,
    pub organization: &'a str,
    pub phone: &'a str,
    pub email: &'a str,
    /// Web address with `https://`.
    pub url: &'a str,
}

/// Save a contact, as a vCard.
pub fn contact(contact: &Contact<'_>) -> Result<String, ContentError> {
    let trimmed = |text: &str, field| {
        check_line(text, field)?;
        Ok(escape(text.trim(), &['\\', ';', ',']))
    };
    let given = trimmed(contact.given_name, "given name")?;
    let family = trimmed(contact.family_name, "family name")?;
    let organization = trimmed(contact.organization, "organization")?;
    let mut name = [given.as_str(), family.as_str()]
        .join(" ")
        .trim()
        .to_string();
    if name.is_empty() {
        name.clone_from(&organization);
    }
    check(
        !name.is_empty(),
        "name",
        "a name or an organization is needed",
    )?;
    let mut out = format!("BEGIN:VCARD\r\nVERSION:3.0\r\nN:{family};{given};;;\r\nFN:{name}\r\n");
    let mut field = |name: &str, value: &str| {
        if !value.is_empty() {
            out.push_str(&format!("{name}:{value}\r\n"));
        }
    };
    field("ORG", &organization);
    if !contact.phone.trim().is_empty() {
        field("TEL", &phone_number(contact.phone)?);
    }
    if !contact.email.trim().is_empty() {
        check_email(contact.email.trim())?;
        field("EMAIL", &trimmed(contact.email, "e-mail address")?);
    }
    if !contact.url.trim().is_empty() {
        field("URL", &url(contact.url)?);
    }
    out.push_str("END:VCARD\r\n");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wifi_password_is_noticed_in_any_case() {
        let code = wifi("Cafe", WifiSecurity::Wpa("espresso"), false).unwrap();
        for text in [code.to_lowercase(), code] {
            assert!(holds_password(format!("\x1b@{text}\n").as_bytes()));
        }
        assert!(!holds_password(b"\x1b@Wi-Fi\n"));
    }

    #[test]
    fn wifi_escapes_and_checks() {
        assert_eq!(
            wifi("Guests", WifiSecurity::Open, false).unwrap(),
            "WIFI:T:nopass;S:Guests;;"
        );
        assert_eq!(
            wifi(r#"a\b;c,d:e"f"#, WifiSecurity::Wpa(r#";:,"\xyz"#), true).unwrap(),
            r#"WIFI:T:WPA;S:a\\b\;c\,d\:e\"f;P:\;\:\,\"\\xyz;H:true;;"#
        );
        for (ssid, security, field) in [
            ("", WifiSecurity::Open, "network name"),
            (&"x".repeat(33), WifiSecurity::Open, "network name"),
            ("a\nb", WifiSecurity::Open, "network name"),
            ("a", WifiSecurity::Wpa("1234567"), "password"),
            ("a", WifiSecurity::Wpa(&"x".repeat(64)), "password"),
            ("a", WifiSecurity::Wpa("pässword"), "password"),
            ("a", WifiSecurity::Wep("1234"), "password"),
            ("a", WifiSecurity::Wep("123456789x"), "password"),
        ] {
            assert_eq!(wifi(ssid, security, false).unwrap_err().field, field);
        }
        assert!(wifi("a", WifiSecurity::Wpa(&"0aF9".repeat(16)), false).is_ok());
        assert!(wifi("a", WifiSecurity::Wep("0123456789"), false).is_ok());
    }

    #[test]
    fn web_addresses() {
        assert_eq!(
            url(" HTTPS://example.com:8080/a b?q=\u{e4}#x ").unwrap(),
            "https://example.com:8080/a%20b?q=%C3%A4#x"
        );
        // What is already encoded stays as it is.
        assert_eq!(
            url("http://example.com/%20").unwrap(),
            "http://example.com/%20"
        );
        for bad in [
            "",
            "example.com",
            "ftp://example.com",
            "javascript:alert(1)",
            "https://",
            "https:///path",
            "https://exa mple.com",
            "https://ex\u{e4}mple.com",
            "https://example.com/\n",
        ] {
            if bad.ends_with('\n') {
                // Outer white space is only trimmed.
                assert!(url(bad).is_ok());
            } else {
                assert!(url(bad).is_err(), "{bad}");
            }
        }
        assert!(url("https://example.com/a\nb").is_err());
    }

    #[test]
    fn phone_numbers_and_messages() {
        assert_eq!(phone("+43 (1) 234-56/78").unwrap(), "tel:+4312345678");
        assert_eq!(phone("112").unwrap(), "tel:112");
        for bad in [
            "",
            "+",
            "12",
            "+43 (0)1 23456",
            "*21*5551234#",
            "12a45",
            "1+234",
        ] {
            assert!(phone(bad).is_err(), "{bad}");
        }
        assert!(phone(&"1".repeat(16)).is_err());
        assert_eq!(
            sms("0660 123", "Table 5: ready\n?").unwrap(),
            "SMSTO:0660123:Table 5: ready\n?"
        );
    }

    #[test]
    fn e_mail() {
        assert_eq!(email("a@b.at", "", "").unwrap(), "mailto:a@b.at");
        assert_eq!(
            email("a+b?c@d.at", "R&D = 1", "x\ny\r\nz").unwrap(),
            "mailto:a+b%3Fc@d.at?subject=R%26D%20%3D%201&body=x%0D%0Ay%0D%0Az"
        );
        assert_eq!(
            email("a@b.at", "", "\u{fc}").unwrap(),
            "mailto:a@b.at?body=%C3%BC"
        );
        for bad in ["", "a", "@b", "a@", "a@b@c", "a b@c", "a,b@c", "a@b,c@d"] {
            assert!(email(bad, "", "").is_err(), "{bad}");
        }
        assert!(email("a@b.at", "x\nBcc: y", "").is_err());
    }

    #[test]
    fn contacts() {
        let text = contact(&Contact {
            given_name: "Ada",
            family_name: "Lovelace; Countess",
            organization: "Analytical, Ltd",
            phone: "+44 20 1234",
            email: "ada@example.com",
            url: "https://example.com",
        })
        .unwrap();
        assert_eq!(
            text,
            "BEGIN:VCARD\r\nVERSION:3.0\r\nN:Lovelace\\; Countess;Ada;;;\r\n\
             FN:Ada Lovelace\\; Countess\r\nORG:Analytical\\, Ltd\r\nTEL:+44201234\r\n\
             EMAIL:ada@example.com\r\nURL:https://example.com\r\nEND:VCARD\r\n"
        );
        let shop = Contact {
            organization: "Shop",
            ..Contact::default()
        };
        assert!(contact(&shop).unwrap().contains("\r\nFN:Shop\r\n"));
        // Odd, but allowed before the @ when quoted.
        let quoted = Contact {
            email: "\"a;b\"@example.com",
            ..shop
        };
        assert!(contact(&quoted)
            .unwrap()
            .contains("EMAIL:\"a\\;b\"@example.com\r\n"));
        assert!(contact(&Contact::default()).is_err());
        // A line break must not start a new property.
        let bad = Contact {
            given_name: "A\r\nTEL:123",
            ..Contact::default()
        };
        assert!(contact(&bad).is_err());
    }
}
