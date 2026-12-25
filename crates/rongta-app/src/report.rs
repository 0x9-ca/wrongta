//! Text of a support report that is safe to send to a stranger.
//!
//! [`Inputs::collect`] reads the facts without changing anything or sending
//! data to a printer, and [`build`] writes them as text. The program sends
//! the report nowhere. A front end shows or saves it and leaves the rest to
//! the user.
//!
//! What a report never contains:
//!
//! * the Wi-Fi key and network name of any saved profile,
//! * the names of documents and of the users who printed them,
//! * print data: a sent command appears with its length only,
//! * full serial numbers. The last characters stay, so that two printers
//!   can still be told apart,
//! * the user's name in paths.
//!
//! [`build`] leaves such data out where it knows it, and then runs
//! [`Redaction`] over every line, because error messages and log entries
//! are free text. Free text can still hold something private that nobody
//! can recognise, such as the name of a picture, so the user should read a
//! report before sharing it. The report says so itself.

use std::fmt::Write;

use rongta_escpos::StatusReport;
use rongta_settings::PrinterSettings;
use rongta_usb::{usb_ids::format_usb_id, DeviceId, UsbPrinter};

use crate::diagnose::{self, Advice, QueueFacts, Severity, StatusFact};
use crate::{jobs, App, LogEntry, LogKind};

/// Log entries in a report, counted from the newest.
const MAX_LOG: usize = 200;
/// Longest line in a report.
const MAX_LINE: usize = 600;
/// Bytes of a printer's answer that are shown. Longer answers can hold a
/// serial number.
const MAX_ANSWER_BYTES: usize = 4;

const REMOVED: &str = "[removed]";
const USER: &str = "[user]";

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------

/// Removes private data from free text.
#[derive(Debug, Clone, Default)]
pub struct Redaction {
    secrets: Vec<String>,
    serials: Vec<String>,
    /// Names of the user and the computer.
    names: Vec<String>,
}

/// Settings whose values are private. The Wi-Fi name is not a secret in the
/// settings table, but it tells where a printer stands.
fn private_settings() -> impl Iterator<Item = &'static rongta_settings::SettingDef> {
    rongta_settings::SETTING_DEFS
        .iter()
        .filter(|def| def.is_secret() || def.id == "wifi_ssid")
}

/// The end of a serial number behind `***`.
pub fn short_serial(serial: &str) -> String {
    let chars: Vec<char> = serial.chars().collect();
    let shown = match chars.len() {
        0..=3 => 0,
        4..=7 => 2,
        _ => 4,
    };
    let end: String = chars[chars.len() - shown..].iter().collect();
    format!("***{end}")
}

/// Replace `needle` (ASCII letters in any case) where `fits` accepts the
/// characters before and after it.
fn replace(
    text: &str,
    needle: &str,
    with: &str,
    fits: impl Fn(Option<char>, Option<char>) -> bool,
) -> String {
    if needle.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let end = at + needle.len();
        let found = text
            .get(at..end)
            .is_some_and(|part| part.eq_ignore_ascii_case(needle));
        if found && fits(text[..at].chars().next_back(), text[end..].chars().next()) {
            out.push_str(with);
            at = end;
        } else {
            out.push(c);
            at += c.len_utf8();
        }
    }
    out
}

fn is_word(c: Option<char>) -> bool {
    c.is_some_and(char::is_alphanumeric)
}

/// Shorten the serial number that follows each `marker`.
fn shorten_after(text: &str, marker: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = find(rest, marker) {
        let start = at + marker.len();
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || "-_.&~".contains(c)))
            .unwrap_or(rest.len());
        // A full stop or a file extension is not part of the number.
        let token = rest[..end].trim_end_matches('.');
        let token = token.strip_suffix(".ini").unwrap_or(token);
        // A socket position (`5&2a5d1e1&0&2`) is no serial number.
        if token.contains('&') || token.is_empty() {
            out.push_str(token);
        } else {
            out.push_str(&short_serial(token));
        }
        rest = &rest[token.len()..];
    }
    out.push_str(rest);
    out
}

/// Position of `needle` (ASCII letters in any case) in `text`.
fn find(text: &str, needle: &str) -> Option<usize> {
    text.char_indices().map(|(at, _)| at).find(|&at| {
        text.get(at..at + needle.len())
            .is_some_and(|part| part.eq_ignore_ascii_case(needle))
    })
}

/// Shorten the instance part of USB paths: `pid_811e#serial#` in an
/// interface path and `PID_811E\serial` in an instance path.
fn shorten_usb_paths(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = find(rest, "pid_") {
        // "pid_", four hex digits and a separator.
        let head = at + 9;
        let Some(separator) = rest.get(at + 8..head).filter(|s| *s == "#" || *s == "\\") else {
            out.push_str(&rest[..at + 4]);
            rest = &rest[at + 4..];
            continue;
        };
        out.push_str(&rest[..head]);
        rest = &rest[head..];
        let end = rest
            .find(|c: char| separator.contains(c) || c.is_whitespace() || "\"'),;".contains(c))
            .unwrap_or(rest.len());
        // A position on the USB tree, or a number shortened before.
        if rest[..end].contains('&') || rest.starts_with("***") || end == 0 {
            out.push_str(&rest[..end]);
        } else {
            out.push_str(&short_serial(&rest[..end]));
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

/// Replace the folder name that follows each `parent` (`\Users\`).
fn replace_folder_after(text: &str, parent: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = find(rest, parent) {
        let start = at + parent.len();
        // A path in quotes can have doubled separators.
        let name = rest[start..].trim_start_matches(['\\', '/']);
        out.push_str(&rest[..rest.len() - name.len()]);
        rest = name;
        // Names can contain spaces, so without another separator the name
        // ends only at a character that no folder name can have. That can
        // remove too much, never too little.
        let end = rest
            .find(|c: char| "\\/:*?\"<>|".contains(c))
            .unwrap_or(rest.len());
        if end > 0 {
            out.push_str(USER);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

impl Redaction {
    /// Knows the current user and the computer from the environment.
    pub fn new() -> Self {
        let mut redaction = Redaction::default();
        for variable in ["USERNAME", "USER", "COMPUTERNAME", "HOSTNAME"] {
            if let Ok(name) = std::env::var(variable) {
                redaction.add_name(&name);
            }
        }
        for variable in ["USERPROFILE", "HOME"] {
            let folder = std::env::var(variable).unwrap_or_default();
            if let Some(name) = folder.rsplit(['\\', '/']).next() {
                redaction.add_name(name);
            }
        }
        redaction
    }

    /// Remove `name` where it is a part of a path or follows a domain.
    pub fn add_name(&mut self, name: &str) {
        let name = name.trim();
        // System accounts say nothing about a person.
        let system = ["root", "system", "public", "default"];
        if !name.is_empty() && !system.iter().any(|s| name.eq_ignore_ascii_case(s)) {
            self.names.push(name.to_string());
        }
    }

    /// Remove the private values of a profile.
    pub fn add_settings(&mut self, settings: &PrinterSettings) {
        for def in private_settings() {
            // A key can start or end with spaces. Another program or the cut
            // at the end of a line may have removed them.
            let value = settings.get_str(def.id).trim();
            if !value.is_empty() {
                self.secrets.push(value.to_string());
            }
        }
    }

    /// Shorten the serial number of `printer`, however it was reported.
    pub fn add_printer(&mut self, printer: &UsbPrinter) {
        // Its instance is its address or the name of its queue, which a
        // report shows.
        if !crate::is_usb_printer(printer) {
            if let Some(queue) = crate::raw_queue::queue_name(printer) {
                self.add_queue(queue);
            }
            return;
        }
        self.serials.extend(printer.serial.clone());
        if let DeviceId::Serial(token) = &printer.id {
            self.serials.push(token.clone());
        }
        let instance = printer.instance.rsplit('\\').next().unwrap_or_default();
        self.serials
            .extend(rongta_usb::usb_serial_from_instance(instance).map(str::to_string));
    }

    /// Shorten the serial number in the name of a queue. The installer calls
    /// it `Rongta <model> (<serial number or device token>)`, and Windows or
    /// the installer can add more in parentheses. The name stays when the
    /// printer is switched off, and then nothing else tells its number.
    pub fn add_queue(&mut self, name: &str) {
        let Some((_, rest)) = name.strip_prefix("Rongta ").and_then(|n| n.split_once(" (")) else {
            return;
        };
        for part in rest.trim_end_matches(')').split(") (") {
            let token = ["SN-", "ID-"]
                .iter()
                .find_map(|kind| part.strip_prefix(kind))
                .unwrap_or(part);
            // A device token has no spaces, unlike `Copy 1`.
            if !token.contains(' ') {
                self.serials.push(token.to_string());
            }
        }
    }

    /// `line` without private data. It should be a single line.
    pub fn apply(&self, line: &str) -> String {
        let mut text = line.to_string();
        // Longest first, so that a secret inside another one cannot leave a
        // part of the longer one behind.
        let mut secrets: Vec<&String> = self.secrets.iter().collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        for secret in secrets {
            // A short value such as "a" is removed only as a whole word.
            let short = secret.chars().count() < 4;
            text = replace(&text, secret, REMOVED, |before, after| {
                !short || (!is_word(before) && !is_word(after))
            });
        }
        // A value that is in no profile: drop what follows the setting's name.
        for def in private_settings() {
            for name in [def.id, def.label] {
                if let Some(at) = find(&text, name) {
                    let end = at + name.len();
                    if !text[end..].trim().is_empty() {
                        text.truncate(end);
                        text.push(' ');
                        text.push_str(REMOVED);
                    }
                }
            }
        }
        for serial in &self.serials {
            // Very short numbers are handled only by the patterns below.
            if serial.chars().count() >= 4 {
                text = replace(&text, serial, &short_serial(serial), |before, after| {
                    !is_word(before) && !is_word(after)
                });
            }
        }
        // Printers that are not connected now, in port names, in names of
        // profile files and in identities.
        // An instance (`ID-`) is a serial number too when the USB device has
        // one of its own.
        for marker in [":SN-", "_SN-", "serial:", ":ID-", "_ID-", "instance:"] {
            text = shorten_after(&text, marker);
        }
        text = shorten_usb_paths(&text);
        for parent in ["\\Users\\", "/Users/", "/home/"] {
            text = replace_folder_after(&text, parent);
        }
        for name in &self.names {
            let separator = |c: Option<char>| matches!(c, Some('\\' | '/'));
            text = replace(&text, name, USER, |before, after| {
                separator(before) && !is_word(after)
            });
        }
        text
    }
}

/// A log entry without print data.
fn log_message(entry: &LogEntry) -> String {
    let data = matches!(entry.kind, LogKind::Sent | LogKind::Received);
    let hex = entry
        .message
        .strip_prefix("TX ")
        .or_else(|| entry.message.strip_prefix("RX "))
        .unwrap_or(&entry.message);
    let mut count = 0;
    let mut cut = false;
    for word in hex.split_whitespace() {
        match word {
            "..." => cut = true,
            _ if word.len() == 2 && word.bytes().all(|b| b.is_ascii_hexdigit()) => count += 1,
            // An ordinary sentence such as "Sent the upload command".
            _ => return entry.message.clone(),
        }
    }
    if !data || count == 0 || (entry.kind == LogKind::Received && count <= MAX_ANSWER_BYTES) {
        return entry.message.clone();
    }
    format!("{}{count} bytes", if cut { "more than " } else { "" })
}

// ---------------------------------------------------------------------------
// Report
// ---------------------------------------------------------------------------

/// Everything a report is made from.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub version: String,
    /// Name and version of the operating system.
    pub os: String,
    /// Processor architecture of the program and, if known, the computer.
    pub arch: String,
    pub elevated: Option<bool>,
    /// When the facts were read, in seconds since 1970 UTC.
    pub now: i64,
    pub printers: Vec<UsbPrinter>,
    /// The queues of these printers and all others with a Rongta driver.
    pub queues: Option<Result<Vec<QueueFacts>, String>>,
    /// Windows' USB printer ports.
    pub ports: Option<Result<Vec<String>, String>>,
    /// One line per installed driver file. `rongta-app` cannot read them, so
    /// the front end fills this in.
    pub driver_files: Vec<String>,
    /// Port name of the printer that `status` is about.
    pub selected: Option<String>,
    pub status: Option<StatusReport>,
    pub status_raw: Option<[Option<u8>; 4]>,
    /// Findings per printer.
    pub findings: Vec<(String, Vec<Advice>)>,
    pub log: Vec<LogEntry>,
    /// More sections: a title and its lines.
    pub sections: Vec<(String, Vec<String>)>,
    pub redaction: Redaction,
}

impl Inputs {
    /// Read the facts about the printers `app` knows. The printers are not
    /// asked anything; the report shows the last status `app` has.
    pub fn collect(app: &App) -> Self {
        let mut redaction = Redaction::new();
        redaction.add_settings(&app.settings);
        let saved = app
            .printers
            .iter()
            .filter_map(|p| app.load_profile(&p.port_name))
            .chain(app.load_default_profile());
        for profile in saved {
            redaction.add_settings(&profile.settings);
        }
        let selected = app.selected_printer().map(|p| p.port_name.clone());
        let findings = app
            .printers
            .iter()
            .map(|printer| {
                let status = match app.status {
                    Some(report) if selected.as_ref() == Some(&printer.port_name) => {
                        StatusFact::Answered(report)
                    }
                    _ => StatusFact::NotAsked,
                };
                let facts = diagnose::gather(printer, status);
                (printer.port_name.clone(), diagnose::diagnose(&facts))
            })
            .collect();
        let ours = |queue: &jobs::Queue| {
            queue.driver.to_ascii_lowercase().contains("rongta")
                || app.printers.iter().any(|p| diagnose::prints_to(queue, p))
        };
        Inputs {
            version: env!("CARGO_PKG_VERSION").into(),
            os: os_version(),
            arch: architecture(),
            elevated: diagnose::elevated(),
            now: jobs::now(),
            printers: app.printers.clone(),
            queues: Some(diagnose::queue_facts(ours)),
            ports: Some(jobs::usb_ports()),
            driver_files: Vec::new(),
            selected,
            status: app.status,
            status_raw: app.status_raw,
            findings,
            log: app.log.clone(),
            sections: Vec::new(),
            redaction,
        }
    }
}

fn architecture() -> String {
    let program = std::env::consts::ARCH;
    // Names the processor even when Windows emulates another one.
    match std::env::var("PROCESSOR_IDENTIFIER") {
        Ok(processor) => format!("{program} program on {processor}"),
        Err(_) => format!("{program} program"),
    }
}

/// `YYYY-MM-DD hh:mm UTC`.
fn utc_text(seconds: i64) -> String {
    let (days, rest) = (seconds.div_euclid(86_400), seconds.rem_euclid(86_400));
    // The reverse of the day count in `jobs`: years start in March, so the
    // leap day comes last, and 146097 days are 400 years.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        rest / 3_600,
        rest / 60 % 60
    )
}

fn yes_no(value: Option<bool>) -> &'static str {
    match value {
        Some(true) => "yes",
        Some(false) => "no",
        None => "unknown",
    }
}

/// Collects lines and redacts each of them.
struct Writer {
    out: String,
    redaction: Redaction,
}

impl Writer {
    fn section(&mut self, title: &str) {
        self.out.push('\n');
        self.line(&format!("[{title}]"));
    }

    fn line(&mut self, text: &str) {
        let one_line: String = text
            .trim_end()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        // Redact before cutting, so that the cut cannot split a secret and
        // leave its first part unrecognised.
        let clean = self.redaction.apply(&one_line);
        let mut chars = clean.chars();
        self.out.extend(chars.by_ref().take(MAX_LINE));
        if chars.next().is_some() {
            self.out.push_str(" ...");
        }
        self.out.push('\n');
    }

    fn list(&mut self, lines: &[String]) {
        for line in lines {
            self.line(line);
        }
        if lines.is_empty() {
            self.line("none");
        }
    }
}

/// The report as plain text.
pub fn build(inputs: &Inputs) -> String {
    let mut redaction = inputs.redaction.clone();
    for printer in &inputs.printers {
        redaction.add_printer(printer);
    }
    for entry in inputs.queues.iter().flatten().flatten() {
        redaction.add_queue(&entry.queue.name);
    }
    let mut w = Writer {
        out: String::new(),
        redaction,
    };
    w.line("Wrongta support report");
    w.line(
        "Serial numbers are shortened. Wi-Fi data, print data and the names of documents and users \
         are left out. Please read the report before you share it.",
    );
    w.line(&format!("Created: {}", utc_text(inputs.now)));

    w.section("Program");
    w.line(&format!("Version: {}", inputs.version));
    w.line(&format!("System: {}", inputs.os));
    w.line(&format!("Processor: {}", inputs.arch));
    w.line(&format!(
        "Administrator rights: {}",
        yes_no(inputs.elevated)
    ));

    w.section("Printers");
    for (number, printer) in (1..).zip(&inputs.printers) {
        printer_lines(&mut w, number, printer);
    }
    if inputs.printers.is_empty() {
        w.line("none found");
    }

    w.section("Windows print queues");
    match &inputs.queues {
        None => w.line("not read"),
        Some(Err(e)) => w.line(&format!("could not be read: {e}")),
        Some(Ok(queues)) => {
            for queue in queues {
                queue_lines(&mut w, queue, inputs.now);
            }
            if queues.is_empty() {
                w.line("none for these printers");
            }
        }
    }

    w.section("USB printer ports");
    match &inputs.ports {
        None => w.line("not read"),
        Some(Err(e)) => w.line(&format!("could not be read: {e}")),
        Some(Ok(ports)) if ports.is_empty() => w.line("none"),
        Some(Ok(ports)) => w.line(&ports.join(", ")),
    }

    w.section("Driver files");
    w.list(&inputs.driver_files);

    w.section("Last printer status");
    if inputs.status.is_none() && inputs.status_raw.is_none() {
        w.line("not read");
    } else {
        if let Some(printer) = &inputs.selected {
            w.line(&format!("Printer: {printer}"));
        }
        w.line(&match &inputs.status {
            Some(report) => format!("Status: {}", report.summary()),
            None => "Status: no complete answer".to_string(),
        });
        let raw: Vec<String> = inputs
            .status_raw
            .iter()
            .flatten()
            .map(|byte| byte.map_or_else(|| "--".to_string(), |b| format!("{b:02X}")))
            .collect();
        if !raw.is_empty() {
            w.line(&format!("Answers to DLE EOT 1 to 4: {}", raw.join(" ")));
        }
    }

    w.section("Findings");
    for (printer, advice) in &inputs.findings {
        w.line(printer);
        for advice in advice {
            let severity = match advice.severity {
                Severity::Problem => "problem",
                Severity::Warning => "warning",
                Severity::Info => "note",
            };
            w.line(&format!(
                "  {severity} {}: {}. {}",
                advice.code, advice.title, advice.explanation
            ));
        }
    }
    if inputs.findings.is_empty() {
        w.line("none");
    }

    for (title, lines) in &inputs.sections {
        w.section(title);
        w.list(lines);
    }

    w.section("Log");
    let skipped = inputs.log.len().saturating_sub(MAX_LOG);
    if skipped > 0 {
        w.line(&format!("({skipped} older entries left out)"));
    }
    for entry in &inputs.log[skipped..] {
        let kind = match entry.kind {
            LogKind::Info => "info",
            LogKind::Success => "done",
            LogKind::Error => "error",
            LogKind::Sent => "sent",
            LogKind::Received => "received",
        };
        w.line(&format!("{kind}: {}", log_message(entry)));
    }
    if inputs.log.is_empty() {
        w.line("empty");
    }
    w.out
}

fn printer_lines(w: &mut Writer, number: usize, printer: &UsbPrinter) {
    let name = printer.model.as_deref().unwrap_or("unknown model");
    let maker = printer.manufacturer.as_deref().unwrap_or("unknown maker");
    w.line(&format!("{number}. {name} ({maker})"));
    w.line(&format!("   Port name: {}", printer.port_name));
    if !crate::is_usb_printer(printer) {
        return;
    }
    w.line(&format!(
        "   USB ID: {}{}",
        format_usb_id((printer.vid, printer.pid)),
        printer
            .revision
            .map(|r| format!(", revision {r:04X}"))
            .unwrap_or_default()
    ));
    w.line(&format!(
        "   Windows port: {}",
        printer.usb_port.as_deref().unwrap_or("none")
    ));
    // Shortened here and not only by the redaction, which does not search
    // for very short numbers.
    let serial = printer.serial.as_deref().map(short_serial);
    w.line(&format!(
        "   Serial number: {}{}",
        serial.as_deref().unwrap_or("none"),
        if printer.serial_conflict {
            ", shared with another printer"
        } else {
            ""
        }
    ));
    let instance = rongta_usb::usb_serial_from_instance(&printer.instance)
        .map_or_else(|| printer.instance.clone(), short_serial);
    w.line(&format!("   USB instance: {instance}"));
}

fn queue_lines(w: &mut Writer, entry: &QueueFacts, now: i64) {
    let queue = &entry.queue;
    w.line(&queue.name);
    w.line(&format!("   Driver: {}", queue.driver));
    w.line(&format!("   Ports: {}", queue.ports.join(", ")));
    let mut state = Vec::new();
    if queue.is_paused() {
        state.push("paused");
    }
    if queue.is_offline() {
        state.push("offline");
    }
    if state.is_empty() {
        state.push("ready");
    }
    w.line(&format!(
        "   State: {} (status {:#X}, attributes {:#X})",
        state.join(", "),
        queue.status,
        queue.attributes
    ));
    w.line(&format!("   Documents: {}", queue.jobs));
    match &entry.jobs {
        Err(e) => w.line(&format!("   The documents could not be read: {e}")),
        Ok(jobs) => {
            for job in jobs {
                let mut text = format!(
                    "   {}: {} (status {:#X}), page {} of {}",
                    job.id,
                    job.describe(queue.is_paused()),
                    job.status,
                    job.pages_printed,
                    job.pages
                );
                if let Some(age) = job.age(now) {
                    let _ = write!(text, ", {} seconds old", age.as_secs());
                }
                w.line(&text);
            }
        }
    }
}

#[cfg(windows)]
use win::os_version;

#[cfg(not(windows))]
fn os_version() -> String {
    std::env::consts::OS.into()
}

/// Windows' name from its registry values. The registry calls Windows 11
/// "Windows 10", so the build number decides.
#[cfg(any(windows, test))]
fn windows_name(build: &str, revision: Option<u32>, release: &str, edition: &str) -> String {
    let name = match build.parse::<u32>() {
        Ok(number) if number >= 22_000 => "Windows 11",
        Ok(number) if number >= 10_240 => "Windows 10",
        _ => "Windows",
    };
    // Servers share the build numbers.
    let name = if edition.starts_with("Server") {
        "Windows Server"
    } else {
        name
    };
    let mut out = name.to_string();
    for part in [release, edition] {
        if !part.is_empty() {
            out.push(' ');
            out.push_str(part);
        }
    }
    let build = if build.is_empty() { "unknown" } else { build };
    let _ = write!(out, " (build {build}");
    if let Some(revision) = revision {
        let _ = write!(out, ".{revision}");
    }
    out.push(')');
    out
}

#[cfg(windows)]
mod win {
    use std::ptr::null_mut;

    use windows_sys::core::PCWSTR;
    use windows_sys::w;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY,
    };

    /// Read one value of the Windows version key into `data`. Returns the
    /// number of bytes.
    fn read<T>(name: PCWSTR, kind: u32, data: &mut [T]) -> Option<usize> {
        let mut size = size_of_val(data) as u32;
        // SAFETY: Both names are terminated literals and `size` is the
        // length of the writable buffer in bytes. T is u16 or u32 here.
        let result = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
                name,
                kind | RRF_SUBKEY_WOW6464KEY,
                null_mut(),
                data.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (result == ERROR_SUCCESS).then_some(size as usize)
    }

    fn text(name: PCWSTR) -> String {
        let mut buffer = [0u16; 128];
        let length = read(name, RRF_RT_REG_SZ, &mut buffer).unwrap_or(0) / 2;
        let units = &buffer[..length.min(buffer.len())];
        String::from_utf16_lossy(units)
            .trim_end_matches('\0')
            .to_string()
    }

    pub(super) fn os_version() -> String {
        let mut revision = [0u32; 1];
        let known = read(w!("UBR"), RRF_RT_REG_DWORD, &mut revision) == Some(4);
        super::windows_name(
            &text(w!("CurrentBuildNumber")),
            known.then_some(revision[0]),
            &text(w!("DisplayVersion")),
            &text(w!("EditionID")),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnose::{healthy, online, with_documents};
    use crate::jobs::PRINTING;
    use crate::sim::demo_printers;
    use rongta_usb::Ieee1284Id;

    fn redaction() -> Redaction {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", "Cafe Guest").unwrap();
        settings.set_text("wifi_key", "s3cret-pass").unwrap();
        let mut redaction = Redaction::default();
        redaction.add_settings(&settings);
        redaction.add_name("alice");
        redaction
    }

    #[test]
    fn wifi_values_are_removed_wherever_they_are() {
        let r = redaction();
        assert_eq!(
            r.apply("cannot join Cafe Guest with s3cret-pass!"),
            "cannot join [removed] with [removed]!"
        );
        // Other case, and inside a longer word.
        assert_eq!(r.apply("xCAFE GUESTx"), "x[removed]x");
    }

    #[test]
    fn unknown_wifi_values_are_removed_after_their_name() {
        let r = Redaction::default();
        let key_label = rongta_settings::def("wifi_key").unwrap().label;
        let ssid_label = rongta_settings::def("wifi_ssid").unwrap().label;
        for (line, expected) in [
            ("wifi_key=hunter22".to_string(), "wifi_key [removed]".into()),
            (
                "set WIFI_KEY hunter22 ok".into(),
                "set WIFI_KEY [removed]".into(),
            ),
            (
                r#"{"wifi_ssid": "Home"}"#.into(),
                r#"{"wifi_ssid [removed]"#.into(),
            ),
            (
                format!("{key_label}: hunter22"),
                format!("{key_label} [removed]"),
            ),
            (
                format!("{ssid_label}: Home"),
                format!("{ssid_label} [removed]"),
            ),
            (
                "unknown setting wifi_key".into(),
                "unknown setting wifi_key".into(),
            ),
        ] {
            assert_eq!(r.apply(&line), expected);
        }
    }

    #[test]
    fn a_short_network_name_does_not_destroy_the_text() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", "a").unwrap();
        let mut r = Redaction::default();
        r.add_settings(&settings);
        assert_eq!(r.apply("joined a at last"), "joined [removed] at last");
    }

    #[test]
    fn a_key_with_outer_spaces_is_removed_at_the_end_of_a_line() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_key", " pass word ").unwrap();
        let mut inputs = Inputs::default();
        inputs.redaction.add_settings(&settings);
        // A report cuts the spaces at the end of a line.
        inputs.log = vec![LogEntry::error("not accepted:  pass word ")];
        let text = build(&inputs);
        assert!(text.contains("not accepted:  [removed]\n"), "{text}");
    }

    #[test]
    fn overlapping_secrets_leave_nothing_behind() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_ssid", "shop").unwrap();
        settings.set_text("wifi_key", "shop1234").unwrap();
        let mut r = Redaction::default();
        r.add_settings(&settings);
        assert_eq!(
            r.apply("key shop1234 for shop"),
            "key [removed] for [removed]"
        );
    }

    #[test]
    fn serial_numbers_keep_only_their_end() {
        for (serial, short) in [
            ("GD100000000000001", "***0001"),
            ("12345678", "***5678"),
            ("1234567", "***67"),
            ("1234", "***34"),
            ("123", "***"),
            ("", "***"),
            ("\u{e4}\u{f6}\u{fc}\u{df}", "***\u{fc}\u{df}"),
        ] {
            assert_eq!(short_serial(serial), short);
        }
        // Without knowing the printer.
        let r = Redaction::default();
        for (line, expected) in [
            (
                "RongtaUSB PORT:SN-GD100000000000001 is no longer connected",
                "RongtaUSB PORT:SN-***0001 is no longer connected",
            ),
            (
                r"Saved settings to D:\x\RongtaUSB_PORT_SN-GD10000001.ini",
                r"Saved settings to D:\x\RongtaUSB_PORT_SN-***0001.ini",
            ),
            ("now serial:ABCDEFGH.", "now serial:***EFGH."),
            (
                r"\\?\usb#vid_0fe6&pid_811e#gd100000000000001#{28d78fad}",
                r"\\?\usb#vid_0fe6&pid_811e#***0001#{28d78fad}",
            ),
            // A USB serial number that Windows uses as the instance.
            (
                "RongtaUSB PORT:ID-GD100000000000001 is no longer connected",
                "RongtaUSB PORT:ID-***0001 is no longer connected",
            ),
            (
                r"Saved settings to D:\x\RongtaUSB_PORT_ID-GD10000001.ini",
                r"Saved settings to D:\x\RongtaUSB_PORT_ID-***0001.ini",
            ),
            ("now instance:ABCDEFGH.", "now instance:***EFGH."),
            (
                r"USB\VID_0FE6&PID_811E\GD100000000000001",
                r"USB\VID_0FE6&PID_811E\***0001",
            ),
        ] {
            assert_eq!(r.apply(line), expected);
            // A second pass changes nothing more.
            assert_eq!(r.apply(expected), expected);
        }
        // Positions on the USB tree are not serial numbers.
        for line in [
            "RongtaUSB PORT:ID-5&2a5d1e1&0&2",
            r"USB\VID_0DD4&PID_0285\5&2a5d1e1&0&2",
            "pid_12",
            "no pid_811e here",
        ] {
            assert_eq!(r.apply(line), line);
        }
    }

    #[test]
    fn a_known_serial_number_is_found_in_free_text() {
        let id = Ieee1284Id::parse("MFG:Rongta;MDL:RP332;SN:Till 0042;");
        let printer = UsbPrinter::new("p".into(), "5&1&0&2".into(), 1, 2, Some(&id));
        let mut r = Redaction::default();
        r.add_printer(&printer);
        assert_eq!(r.apply("unit till 0042, ok"), "unit ***0042, ok");
        // The sanitised form in the port name ends in a hash.
        let text = r.apply(&printer.port_name);
        assert!(text.starts_with("RongtaUSB PORT:SN-***"), "{text}");
        assert!(!text.contains("0042"), "{text}");
    }

    #[test]
    fn user_names_are_removed_from_paths() {
        let r = redaction();
        for (line, expected) in [
            (
                r"C:\Users\Bob Smith\AppData\Roaming\Wrongta\x.ini",
                r"C:\Users\[user]\AppData\Roaming\Wrongta\x.ini",
            ),
            (r"c:\users\BOBSMI~1\x", r"c:\users\[user]\x"),
            ("C:/Users/bob/x", "C:/Users/[user]/x"),
            ("/home/bob/.config/wrongta", "/home/[user]/.config/wrongta"),
            (
                r"cannot open C:\Users\bob: access denied",
                r"cannot open C:\Users\[user]: access denied",
            ),
            (r"C:\Users\bob", r"C:\Users\[user]"),
            // As Rust and JSON write a path in quotes.
            (r#""C:\\Users\\bob\\x""#, r#""C:\\Users\\[user]\\x""#),
            (r"D:\Profiles\Alice\x", r"D:\Profiles\[user]\x"),
            (r"SHOP\alice printed", r"SHOP\[user] printed"),
            // Only as a whole part of a path.
            (r"D:\alicecorp\x", r"D:\alicecorp\x"),
            ("Alice's till", "Alice's till"),
        ] {
            assert_eq!(r.apply(line), expected);
        }
    }

    #[test]
    fn log_entries_lose_their_print_data() {
        let message = |entry: LogEntry| log_message(&entry);
        assert_eq!(
            message(LogEntry::sent(crate::format_hex(b"secret text"))),
            "11 bytes"
        );
        assert_eq!(
            message(LogEntry::sent(crate::format_hex(&[0x41; 500]))),
            "more than 53 bytes"
        );
        assert_eq!(
            message(LogEntry::sent("Sent the upload command for 1 logo.")),
            "Sent the upload command for 1 logo."
        );
        // A status answer helps, a longer one can be a serial number.
        assert_eq!(message(LogEntry::received("TX 5F 01")), "TX 5F 01");
        assert_eq!(
            message(LogEntry::received("RX 5F 31 32 33 34 00")),
            "6 bytes"
        );
        assert_eq!(message(LogEntry::info("Ready")), "Ready");
    }

    fn inputs() -> Inputs {
        let mut facts = healthy();
        with_documents(&mut facts, &[(PRINTING, 200)]);
        let findings = vec![(facts.printer.clone(), diagnose::diagnose(&facts))];
        Inputs {
            version: "1.2.3".into(),
            os: windows_name("26100", Some(1234), "24H2", "Professional"),
            arch: "x86_64 program".into(),
            elevated: Some(false),
            now: facts.now,
            printers: demo_printers(),
            queues: Some(facts.queues),
            ports: Some(Ok(vec!["USB001".into(), "USB003".into()])),
            driver_files: vec!["rongta.gpd 2026-01-01".into()],
            selected: Some(facts.printer),
            status: Some(online()),
            status_raw: Some([Some(0x12), Some(0x12), None, Some(0x1E)]),
            findings,
            log: vec![
                LogEntry::info("Ready"),
                LogEntry::sent(crate::format_hex(b"private text")),
                LogEntry::error("wifi_key: hunter22 is too short\nsecond line"),
                LogEntry::success(r"Saved settings to C:\Users\alice\DEMO0001.ini"),
            ],
            sections: vec![("Extra".into(), vec!["SSID is Cafe Guest".into()])],
            redaction: redaction(),
        }
    }

    #[test]
    fn a_report_has_every_section_and_no_private_data() {
        let text = build(&inputs());
        for expected in [
            "Version: 1.2.3",
            "System: Windows 11 24H2 Professional (build 26100.1234)",
            "Administrator rights: no",
            "1. RP80 (Rongta)",
            "Port name: RongtaUSB PORT:SN-***0001",
            "USB ID: 0DD4:0285",
            "shared with another printer",
            "Driver: Rongta Receipt 80mm",
            "1: printing (status 0x10), page 0 of 0, 200 seconds old",
            "USB001, USB003",
            "rongta.gpd 2026-01-01",
            "Status: online",
            "Answers to DLE EOT 1 to 4: 12 12 -- 1E",
            "problem document-stuck: ",
            "[Extra]",
            "sent: 12 bytes",
        ] {
            assert!(text.contains(expected), "{expected}\nin\n{text}");
        }
        for private in [
            "DEMO0001", "alice", "private", "hunter22", "s3cret", "Cafe", "70 72 69",
        ] {
            assert!(
                !text.to_lowercase().contains(&private.to_lowercase()),
                "{private}\nin\n{text}"
            );
        }
        assert!(text.contains("error: wifi_key [removed]\n"));
    }

    #[test]
    fn a_network_printer_and_a_queue_keep_their_names() {
        use crate::Backend;
        let addresses = ["192.168.1.50", "kitchen.local", "[fe80::1]:9101"];
        let network = addresses.map(|a| a.parse::<crate::net::NetAddress>().unwrap().printer());
        let mut queue = crate::raw_queue::QueueBackend::new("Kitchen (Copy 1)".into());
        for printer in network.into_iter().chain(queue.printers().unwrap()) {
            let text = build(&Inputs {
                printers: vec![printer.clone()],
                ..Inputs::default()
            });
            let line = format!("Port name: {}\n", printer.port_name);
            assert!(text.contains(&line), "{text}");
            assert!(!text.contains("USB ID"), "{text}");
        }
    }

    #[test]
    fn queues_of_printers_that_are_switched_off_show_no_serial_number() {
        use crate::Backend;
        let names = [
            ("Rongta RP332 (8H24071200123)", "Rongta RP332 (***0123)"),
            ("Rongta RP332 (8H24071200124) (2)", "Rongta RP332 (***0124) (2)"),
            (
                "Rongta RP332 (8H24071200125) (redirected 3)",
                "Rongta RP332 (***0125) (redirected 3)",
            ),
            ("Rongta 80Series2 (ID-gd100000000000001)", "Rongta 80Series2 (ID-***0001)"),
            ("Rongta RP80 (SN-8H24071200126)", "Rongta RP80 (SN-***0126)"),
            // Names that somebody else gave.
            ("Rongta Receipt 80mm (Copy 1)", "Rongta Receipt 80mm (Copy 1)"),
            ("Kitchen (Copy 1)", "Kitchen (Copy 1)"),
            ("Rongta", "Rongta"),
        ];
        let mut facts = healthy();
        let entry = facts.queues.as_mut().unwrap().remove(0);
        let queues = names.map(|(name, _)| {
            let mut entry = entry.clone();
            entry.queue.name = name.into();
            entry
        });
        let text = build(&Inputs {
            queues: Some(Ok(queues.to_vec())),
            log: names
                .map(|(name, _)| LogEntry::info(format!("Saved the settings of {name}.")))
                .to_vec(),
            ..Inputs::default()
        });
        for (_, shown) in names {
            assert!(text.contains(&format!("\n{shown}\n")), "{shown}\nin\n{text}");
            assert!(text.contains(&format!("info: Saved the settings of {shown}.\n")), "{text}");
        }

        // A queue used as the printer, while Windows does not list its queues.
        let mut queue = crate::raw_queue::QueueBackend::new(names[0].0.into());
        let text = build(&Inputs {
            printers: queue.printers().unwrap(),
            queues: Some(Err("the spooler is stopped".into())),
            ..Inputs::default()
        });
        assert!(text.contains(names[0].1), "{text}");
        assert!(!text.contains("8H2407"), "{text}");
    }

    #[test]
    fn missing_facts_are_named() {
        let text = build(&Inputs {
            queues: Some(Err("the spooler is stopped".into())),
            ..Inputs::default()
        });
        assert!(text.contains("none found"));
        assert!(text.contains("could not be read: the spooler is stopped"));
        assert!(text.contains("[Last printer status]\nnot read"));
        assert!(text.contains("Created: 1970-01-01 00:00 UTC"));
    }

    #[test]
    fn long_logs_and_lines_are_cut() {
        let mut log: Vec<_> = (0..MAX_LOG + 5)
            .map(|i| LogEntry::info(format!("entry {i}")))
            .collect();
        log.push(LogEntry::info("x".repeat(MAX_LINE * 2)));
        let text = build(&Inputs {
            log,
            ..Inputs::default()
        });
        assert!(text.contains("(6 older entries left out)"));
        assert!(!text.contains("entry 5\n") && text.contains("entry 6\n"));
        assert!(text.lines().all(|l| l.chars().count() <= MAX_LINE + 4));
    }

    #[test]
    fn a_line_break_cannot_hide_a_secret_from_the_redaction() {
        let mut inputs = inputs();
        inputs.log = vec![LogEntry::error("s3cret-pass\ns3cret-pass")];
        assert!(build(&inputs).contains("error: [removed] [removed]"));
    }

    #[test]
    fn collecting_works_without_windows_and_without_a_printer() {
        let mut app = App::new(std::env::temp_dir().join("wrongta-report-test-unused"));
        app.printers = demo_printers();
        app.selected = Some(0);
        app.settings.set_text("wifi_key", "s3cret-pass").unwrap();
        app.log.push(LogEntry::info("key is s3cret-pass"));
        let text = build(&Inputs::collect(&app));
        assert!(text.contains(env!("CARGO_PKG_VERSION")));
        assert!(text.contains("info: key is [removed]"));
        assert!(!text.contains("DEMO0001"));
    }

    #[test]
    fn windows_versions_are_named_by_build() {
        for (build, revision, release, edition, name) in [
            (
                "26100",
                Some(1),
                "24H2",
                "Core",
                "Windows 11 24H2 Core (build 26100.1)",
            ),
            (
                "19045",
                None,
                "22H2",
                "Professional",
                "Windows 10 22H2 Professional (build 19045)",
            ),
            (
                "20348",
                Some(5),
                "21H2",
                "ServerStandard",
                "Windows Server 21H2 ServerStandard (build 20348.5)",
            ),
            ("", None, "", "", "Windows (build unknown)"),
        ] {
            assert_eq!(windows_name(build, revision, release, edition), name);
        }
    }

    #[test]
    fn times_are_written_in_utc() {
        for (seconds, text) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_825_600, "2000-02-29 12:00 UTC"),
            (1_735_689_599, "2024-12-31 23:59 UTC"),
            (-1, "1969-12-31 23:59 UTC"),
        ] {
            assert_eq!(utc_text(seconds), text);
        }
    }
}
