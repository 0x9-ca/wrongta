//! Printer data as a list of commands, for `decode` and `--dry-run`.

use rongta_escpos::decode::{decode, Command};
use rongta_escpos::guard::{inspect, Policy};

use crate::json::{object, Json};
use crate::output::{self, out};

/// Start of the text in a QR code that opens a Wi-Fi network. The password
/// follows in plain text.
const WIFI: &[u8] = b"WIFI:";

/// Whether `data` has the password of a Wi-Fi network, so that it must not
/// be shown or logged without being asked for.
pub(crate) fn holds_password(data: &[u8]) -> bool {
    data.windows(WIFI.len()).any(|part| part == WIFI)
}

/// How to print codes that hold a password.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Passwords {
    Show,
    Hide,
}

/// Print one line for every command in `data`, and set the fields of the JSON
/// document: the commands and what the check before sending says about them.
pub(crate) fn print(data: &[u8], passwords: Passwords) {
    let mut commands = Vec::new();
    for command in decode(data) {
        let (notation, meaning) = texts(&command, passwords);
        if output::json() {
            commands.push(object! {
                "offset" => command.offset,
                "length" => command.bytes.len(),
                "command" => notation,
                "meaning" => meaning,
            });
        } else {
            out!("{:06}  {notation:<28}  {meaning}", command.offset);
        }
    }
    output::document(object! {
        "bytes" => data.len(),
        "policy" => policy_name(inspect(data).policy()),
        "commands" => commands,
        "findings" => findings_json(data),
    });
}

fn texts(command: &Command<'_>, passwords: Passwords) -> (String, String) {
    if passwords == Passwords::Hide && holds_password(command.bytes) {
        let hidden = "not shown, because it holds a Wi-Fi password";
        return (format!("[{} bytes]", command.bytes.len()), hidden.into());
    }
    (command.notation(), command.describe())
}

/// What the program does with the data, as a stable name for scripts.
pub(crate) fn policy_name(policy: Policy) -> &'static str {
    match policy {
        Policy::Send => "send",
        Policy::Warn => "warn",
        Policy::Confirm => "confirm",
        Policy::Refuse => "refuse",
    }
}

pub(crate) fn findings_json(data: &[u8]) -> Vec<Json> {
    inspect(data)
        .findings()
        .iter()
        .map(|finding| {
            object! {
                "finding" => finding.class.label(),
                "policy" => policy_name(finding.class.policy()),
                "offset" => finding.offset,
                "detail" => &finding.detail,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::{EscPos, QrErrorCorrection};

    #[test]
    fn a_wifi_password_is_shown_only_on_request() {
        let mut esc = EscPos::new();
        esc.qr(
            b"WIFI:T:WPA;S:Cafe;P:espresso;;",
            4,
            QrErrorCorrection::Medium,
        )
        .unwrap();
        // In the text of a receipt as well.
        esc.line("WIFI:T:WPA;S:Cafe;P:espresso;;");
        let data = esc.into_bytes();
        assert!(holds_password(&data));
        let shown = |passwords| -> String {
            decode(&data)
                .map(|command| {
                    let (notation, meaning) = texts(&command, passwords);
                    notation + &meaning
                })
                .collect()
        };
        assert!(shown(Passwords::Show).contains("espresso"));
        assert!(!shown(Passwords::Hide).contains("espresso"));
        assert!(!holds_password(b"\x1b@Wi-Fi\n"));
    }
}
