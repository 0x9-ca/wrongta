//! egui user interface.
//!
//! Device and installation operations run on worker threads (see [`Jobs`]),
//! so the window keeps responding while a printer or the spooler is slow.
//! At most one operation runs per device (plus one enumeration and one
//! Windows installation task at a time), and every outcome is written to
//! the Activity log. Each outcome appears once on the page. Windows queue
//! settings saves use the status line below the tab's buttons. For other
//! operations, failures appear in the error banner at the top of the page
//! and successes appear in a toast.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, RichText};
use rongta_app::user_files::{self, WriteMode};
use rongta_app::{
    default_settings_dir, App, Backend, Connection, LogEntry, LogKind, StoredLogoError, TestPage,
    UsbBackend,
};
use rongta_escpos::{BarcodeKind, CutMode, EscPos, QrErrorCorrection, StatusReport};
use rongta_image::logo;
use rongta_image::stored_logos::{self, LogoList};
use rongta_settings::{defs_in, Gpd, Kind, PrinterSettings, Section, SettingDef, SettingValue};
use rongta_driver::queues::{queues_of_printer, QueueInfo};
use rongta_usb::{normalize_device_key, Ieee1284Id, UsbPrinter};

/// The program's own name. Wrongta is this project, not Rongta's software:
/// "Rongta" stays only where it names the printers, their driver and other
/// Windows objects.
const APP_TITLE: &str = "Wrongta Printer Tool";

/// The type scale in docs/ui-readability.md uses points. Fluent's Caption
/// is the smallest size at 12 points, and Body is 14 points.
const TEXT_SMALL: f32 = 12.0;
const TEXT_BODY: f32 = 14.0;
const TEXT_BUTTON: f32 = 14.0;
const TEXT_MONO: f32 = 13.0;
const TEXT_HEADING: f32 = 20.0;
/// The host test checks that every text colour in the palette described in
/// docs/ui-readability.md has at least 4.5:1 contrast on both the panel
/// (gray 27) and the selection fill. All text uses this palette.
/// Normal text has about 10.8:1 contrast on the panel.
const TEXT_COLOR: Color32 = Color32::from_gray(205);
/// Weak text (help, secondary lines): about 7.8:1 on the panel.
const WEAK_TEXT: Color32 = Color32::from_gray(175);
/// Accent (information tags, sent bytes, links): blue.
const ACCENT: Color32 = Color32::from_rgb(140, 190, 240);
/// Warning: amber. Only for the warning tag and its one short line.
const WARNING: Color32 = Color32::from_rgb(255, 196, 100);
/// Error: light red. Only for the error tag or the short head of an error.
const ERROR: Color32 = Color32::from_rgb(255, 140, 130);
/// Success: green.
const SUCCESS: Color32 = Color32::from_rgb(130, 215, 140);
/// The selected list entry's and the save buttons' fill: darker than
/// egui's (0, 92, 128) so the amber warning line keeps 4.5:1 on it.
const SELECTION_FILL: Color32 = Color32::from_rgb(0, 70, 100);
/// The program stores the text size as a whole percentage in
/// TEXT_SIZE_FILE in the settings folder.
const TEXT_SIZE_MIN: u32 = 50;
const TEXT_SIZE_MAX: u32 = 300;
const TEXT_SIZE_STEP: u32 = 10;
const TEXT_SIZE_FILE: &str = "text-size.txt";
/// The settings rows use the window width up to this, with the help text
/// in a column of at most HELP_MAX (about 80 characters at Body size).
const CONTENT_MAX: f32 = 1100.0;
const HELP_MAX: f32 = 600.0;
const CONTROL_MIN: f32 = 280.0;
const COLUMN_GAP: f32 = 24.0;
/// Below this width a setting's control goes under its help text.
const STACK_BELOW: f32 = 640.0;
/// The width the line between "Printers" and its count takes (the line sits in
/// its middle, so about 6 points plus the item spacing on each side).
const HEADING_LINE_SPACE: f32 = 12.0;
/// The space between the settings controls and the right edge of the page.
const CONTROL_RIGHT_MARGIN: f32 = 12.0;
const SETTINGS_AREA_MIN: f32 = 120.0;
/// Room kept under the settings area for the separator and the bar's margins.
const BAR_MARGIN: f32 = 16.0;

/// Each tab selects which settings to show from a section. The GUI splits
/// Communication into Serial and Network tabs. The saved settings, the INI
/// file and rongta_settings::Section retain a single Communication section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    All,
    Serial,
    Network,
}

/// The serial settings of the Communication section: the Serial tab.
const SERIAL_IDS: [&str; 5] = [
    "serial_baud",
    "serial_bits",
    "serial_parity",
    "serial_stop_bits",
    "serial_handshake",
];

/// The Network tab shows the Communication section's Wi-Fi settings under
/// the Wi-Fi switch only for printers known to support Wi-Fi. No Apply
/// group (rongta_settings::ConfigGroup) sends them, and the program never
/// sends 1F 77.
const WIFI_IDS: [&str; 3] = ["wifi_mode", "wifi_ssid", "wifi_key"];

/// The printer models the program knows have Wi-Fi (the model name the
/// printer reports, case ignored). None today: the RP33X manual lists Wi-Fi
/// on no RP33X model (dev\rp332-commands-from-printertool.md section 4).
/// Add a model here to give its Network tab the Ethernet / Wi-Fi switch.
const WIFI_MODELS: &[&str] = &[];

/// Whether the program knows that `model` has Wi-Fi. Never assumed.
fn model_has_wifi(model: Option<&str>) -> bool {
    model.is_some_and(|m| WIFI_MODELS.iter().any(|w| m.trim().eq_ignore_ascii_case(w)))
}

impl Part {
    fn shows(self, id: &str) -> bool {
        match self {
            Part::All => true,
            Part::Serial => SERIAL_IDS.contains(&id),
            Part::Network => !SERIAL_IDS.contains(&id) && !WIFI_IDS.contains(&id),
        }
    }
}

/// Whether a Settings tab shows an Apply group: when the group holds one of
/// the tab's settings. The Ethernet and MAC groups hold only Network
/// settings, so they show on the Network tab alone. The bytes a group sends
/// come from the saved settings (Settings::group_frames), whatever the tab.
fn group_on_tab(group: rongta_settings::ConfigGroup, section: Section, part: Part) -> bool {
    group
        .ids()
        .iter()
        .any(|id| rongta_settings::def(id).is_some_and(|d| d.section == section && part.shows(d.id)))
}

/// The Settings tabs in order: every section, Communication as Serial and
/// Network.
fn settings_tabs() -> Vec<(Section, Part)> {
    let mut tabs = Vec::new();
    for section in Section::ALL {
        if section == Section::Communication {
            tabs.push((section, Part::Serial));
            tabs.push((section, Part::Network));
        } else {
            tabs.push((section, Part::All));
        }
    }
    tabs
}

/// A Settings tab's name.
fn tab_label(section: Section, part: Part) -> &'static str {
    match part {
        Part::Serial => "Serial",
        Part::Network => "Network",
        Part::All => section.label(),
    }
}

/// A Settings tab's short key.
#[cfg(test)]
fn tab_key(section: Section, part: Part) -> &'static str {
    match part {
        Part::Serial => "serial",
        Part::Network => "network",
        Part::All => section.key(),
    }
}

/// The program's type scale and text colours, on every style of `ctx`.
fn apply_style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::new(TEXT_SMALL, FontFamily::Proportional)),
            (TextStyle::Body, FontId::new(TEXT_BODY, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(TEXT_BUTTON, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(TEXT_MONO, FontFamily::Monospace)),
            (TextStyle::Heading, FontId::new(TEXT_HEADING, FontFamily::Proportional)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        if style.visuals.dark_mode {
            style.visuals.widgets.noninteractive.fg_stroke.color = TEXT_COLOR;
            style.visuals.weak_text_color = Some(WEAK_TEXT);
            style.visuals.warn_fg_color = WARNING;
            style.visuals.error_fg_color = ERROR;
            style.visuals.hyperlink_color = ACCENT;
            style.visuals.selection.bg_fill = SELECTION_FILL;
        }
    });
}

/// The warning label and text share one amber line. The colour identifies
/// the warning, so it needs no leading "!".
fn warning_ui(ui: &mut egui::Ui, short: &str, detail: &str) {
    let text = warning_text(short, detail);
    ui.label(RichText::new(text).color(WARNING));
}

/// The text of a warning line.
fn warning_text(short: &str, detail: &str) -> String {
    if detail.is_empty() {
        short.to_string()
    } else {
        format!("{short}: {detail}")
    }
}

/// An error: its short head (the text before the first ": ") in the error
/// colour, the rest in the normal text colour.
fn error_ui(ui: &mut egui::Ui, message: &str) {
    let (head, rest) = message.split_once(": ").unwrap_or((message, ""));
    ui.horizontal_wrapped(|ui| {
        if rest.is_empty() {
            ui.label(RichText::new(head).color(ERROR));
        } else {
            ui.label(RichText::new(format!("{head}:")).color(ERROR));
            ui.label(rest);
        }
    });
}

/// Windows' Settings > Accessibility > Text size in whole percent: 100 to
/// 225. A missing or out-of-range value is 100 percent.
fn windows_text_size(percent: Option<u32>) -> u32 {
    match percent {
        Some(p) if (100..=225).contains(&p) => p,
        _ => 100,
    }
}

/// The remembered text size (docs/ui-readability.md): one line, a whole
/// percent from 50 to 300 (2 or 3 ASCII digits, ASCII spaces and line
/// ends around it). Anything else is an error, and the caller falls back
/// to the Windows value.
fn parse_text_size(bytes: &[u8]) -> Result<u32, String> {
    let s = bytes.trim_ascii();
    if !(2..=3).contains(&s.len()) || !s.iter().all(u8::is_ascii_digit) {
        return Err(format!(
            "is not a whole percent from {TEXT_SIZE_MIN} to {TEXT_SIZE_MAX}"
        ));
    }
    let percent = s.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
    if (TEXT_SIZE_MIN..=TEXT_SIZE_MAX).contains(&percent) {
        Ok(percent)
    } else {
        Err(format!(
            "{percent} is outside {TEXT_SIZE_MIN} to {TEXT_SIZE_MAX} percent"
        ))
    }
}

/// The remembered text size in `dir`: None without a file, an error for a
/// file that cannot be read or does not hold a valid value. At most 16
/// bytes are read.
fn load_text_size(dir: &std::path::Path) -> Result<Option<u32>, String> {
    use std::io::Read;
    let path = dir.join(TEXT_SIZE_FILE);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut bytes = Vec::with_capacity(17);
    file.take(17)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() > 16 {
        return Err(format!("{}: longer than 16 bytes", path.display()));
    }
    parse_text_size(&bytes)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Save the text size in the settings folder.
fn save_text_size(dir: &std::path::Path, percent: u32) -> std::io::Result<()> {
    let tmp = dir.join(format!("{TEXT_SIZE_FILE}.tmp"));
    let text = format!("{percent}\n");
    user_files::write(
        dir,
        &dir.join(TEXT_SIZE_FILE),
        &text,
        WriteMode::Replace {
            temporary: &tmp,
            remove_on_failure: false,
        },
    )
    .map_err(|e| e.source)
}

fn clamp_text_size(percent: u32) -> u32 {
    percent.clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX)
}

/// A change of Windows' Text size from `old` to `new` percent applies on
/// top of the user's own text size: it is multiplied by new / old.
fn text_size_after_windows_change(current: u32, old: u32, new: u32) -> u32 {
    if old == 0 {
        return clamp_text_size(current);
    }
    clamp_text_size((current * new + old / 2) / old)
}

/// A key or button of the text size control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextSizeKey {
    /// [+] or Ctrl+plus: 10 points larger.
    Larger,
    /// [-] or Ctrl+minus: 10 points smaller.
    Smaller,
    /// Ctrl+0: the Windows Text size value.
    Windows,
}

fn text_size_after_key(current: u32, key: TextSizeKey, windows: u32) -> u32 {
    clamp_text_size(match key {
        TextSizeKey::Larger => current + TEXT_SIZE_STEP,
        TextSizeKey::Smaller => current.saturating_sub(TEXT_SIZE_STEP),
        TextSizeKey::Windows => windows,
    })
}

/// A NUL-terminated UTF-16 copy of an ASCII string, made at compile time
/// (the 2 second re-read allocates nothing).
#[cfg(windows)]
const fn wide<const N: usize>(s: &str) -> [u16; N] {
    let b = s.as_bytes();
    assert!(b.len() < N);
    let mut out = [0u16; N];
    let mut i = 0;
    while i < b.len() {
        out[i] = b[i] as u16;
        i += 1;
    }
    out
}

#[cfg(windows)]
const TEXT_SCALE_KEY_STR: &str = "Software\\Microsoft\\Accessibility";
#[cfg(windows)]
const TEXT_SCALE_KEY: [u16; TEXT_SCALE_KEY_STR.len() + 1] = wide(TEXT_SCALE_KEY_STR);
#[cfg(windows)]
const TEXT_SCALE_NAME_STR: &str = "TextScaleFactor";
#[cfg(windows)]
const TEXT_SCALE_NAME: [u16; TEXT_SCALE_NAME_STR.len() + 1] = wide(TEXT_SCALE_NAME_STR);

/// The Text size percent that Windows keeps for this user
/// (HKCU\Software\Microsoft\Accessibility, TextScaleFactor).
#[cfg(windows)]
fn read_text_scale_percent() -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key = &TEXT_SCALE_KEY;
    let name = &TEXT_SCALE_NAME;
    let mut value: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated UTF-16, `value` holds the
    // 4 bytes that RRF_RT_REG_DWORD allows and `size` says so.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut value as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(value)
}

#[cfg(not(windows))]
fn read_text_scale_percent() -> Option<u32> {
    None
}

pub fn run(demo: bool) -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_drag_and_drop(true)
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title(APP_TITLE),
        ..Default::default()
    };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(RongtaGui::new(cc, demo)))),
    )
    .map_err(|e| e.to_string())
}

/// Render every page once without a window; used by `--self-check` and tests.
pub fn self_check(demo: bool) -> Result<(), String> {
    let ctx = egui::Context::default();
    let mut gui = RongtaGui::headless(demo);
    let draw_frame = |gui: &mut RongtaGui| {
        gui.poll_jobs();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
    };
    let mut confirmation = Some(gui.prepare_logo_check()?);
    for tab in Tab::ALL {
        gui.tab = tab;
        for section in Section::ALL {
            gui.settings_section = section;
            if tab == Tab::Settings && section == Section::Logo {
                gui.pending_logo = confirmation.take();
            }
            gui.settings_queue_tab = false;
            draw_frame(&mut gui);
        }
        // The Windows queue settings tab of the Settings page.
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        draw_frame(&mut gui);
        gui.settings_queue_tab = false;
    }
    // The dialogs.
    for confirm in [Confirm::SwitchPrinter(String::new(), String::new()), Confirm::RemoveQueues] {
        gui.confirm = Some(confirm);
        draw_frame(&mut gui);
    }
    gui.confirm = None;
    gui.toast("self-check", true);
    gui.poll_jobs();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.toast_area(ui.ctx()));
    output.textures_delta.clear();
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Dashboard,
    Settings,
    Tools,
    Status,
    Windows,
    Log,
}

impl Tab {
    const ALL: [Tab; 6] = [
        Tab::Dashboard,
        Tab::Settings,
        Tab::Tools,
        Tab::Status,
        Tab::Windows,
        Tab::Log,
    ];
    fn label(self) -> &'static str {
        match self {
            Tab::Dashboard => "Dashboard",
            Tab::Settings => "Settings",
            Tab::Tools => "Tools",
            Tab::Status => "Status",
            Tab::Windows => "Windows printers",
            Tab::Log => "Activity",
        }
    }
}

struct ToolState {
    text: String,
    hex: String,
    barcode_kind: usize,
    barcode_data: String,
    barcode_height: u8,
    barcode_width: u8,
    qr_data: String,
    qr_module: u8,
    qr_ec: usize,
    feed: u8,
    cut_full: bool,
    align: usize,
    bold: bool,
    underline: u8,
    width: u8,
    height: u8,
    inverse: bool,
    logo_path: String,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            text: "Hello from wrongta-tool".into(),
            hex: "1B 40 0A".into(),
            barcode_kind: 4,
            barcode_data: "1234567890".into(),
            barcode_height: 60,
            barcode_width: 2,
            qr_data: "https://github.com/0x9-ca/wrongta".into(),
            qr_module: 4,
            qr_ec: 1,
            feed: 3,
            cut_full: false,
            align: 0,
            bold: false,
            underline: 0,
            width: 1,
            height: 1,
            inverse: false,
            logo_path: String::new(),
        }
    }
}

struct Toast {
    message: String,
    ok: bool,
    at: Instant,
}

/// A question the user must answer before the GUI continues.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Confirm {
    /// Switch to the printer with this port name (shown by the name, its
    /// Windows queues) although the settings have unsaved changes.
    SwitchPrinter(String, String),
    /// Delete every Rongta print queue.
    RemoveQueues,
}

// ---------------------------------------------------------------------------
// Background jobs
// ---------------------------------------------------------------------------

/// Which backend new jobs use. Each job creates its own backend on its
/// worker thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendKind {
    Usb,
    Demo,
}

impl BackendKind {
    fn make(self) -> Box<dyn Backend> {
        match self {
            BackendKind::Usb => Box::new(UsbBackend),
            BackendKind::Demo => Box::new(DemoBackend::new()),
        }
    }

    /// The Rongta print queues as Windows has them now (current names and
    /// ports). The demo has none.
    fn queues(self) -> Result<Vec<QueueInfo>, String> {
        match self {
            BackendKind::Usb => list_rongta_queue_infos(),
            BackendKind::Demo => Ok(Vec::new()),
        }
    }
}

/// Resource a job uses exclusively. Only one job per key runs at a time.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum JobKey {
    /// USB enumeration (Refresh).
    Enumerate,
    /// One device, by normalized interface path.
    Device(String),
    LogoFiles(String),
    /// Spooler / installation tasks.
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows,
    /// Reading or writing the Windows settings of a print queue.
    Queue,
}

impl JobKey {
    fn device(printer: &UsbPrinter) -> Self {
        JobKey::Device(normalize_device_key(&printer.path))
    }
}

/// One operation on a printer, run by [`run_device_op`].
enum DeviceOp {
    Write(Vec<u8>),
    SendHex(String),
    PrintTest(TestPage),
    Initialize,
    FeedCut { feed: u8, mode: CutMode },
    SelfTest,
    Apply(PrinterSettings),
    ApplyGroup(PrinterSettings, rongta_settings::ConfigGroup),
    QueryCounter,
    PrintStoredLogo(u32),
    UploadLogos(LogoList),
    ClearLogos,
    QueryStatus,
    Logo { path: String, paper_width_mm: u32 },
}

/// What a device operation produced.
struct DeviceOutcome {
    printer: UsbPrinter,
    result: Result<(), String>,
    log: Vec<LogEntry>,
    status_query: bool,
    status: Option<StatusReport>,
    status_raw: Option<[Option<u8>; 4]>,
    applied: Option<AppliedSettings>,
    logos: Option<LogoAttempt>,
    storage_error: Option<String>,
}

struct AppliedSettings {
    settings: PrinterSettings,
    description: String,
}

/// What a Windows installation task produced.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
struct WindowsOutcome {
    /// New text for the output box.
    output: Option<String>,
    /// Summary for the toast and the log.
    message: String,
    ok: bool,
    /// Do not toast or log a success (background checks).
    quiet: bool,
    /// Fresh port monitor state.
    monitor: Option<Result<bool, String>>,
    /// Refresh the queue list after installation or removal.
    registry_changed: bool,
    removal_finished: bool,
}

#[derive(PartialEq, Eq)]
enum RemovalRefresh {
    Idle,
    // An enumeration started before removal may still report the old queues.
    WaitingForEarlierRefresh,
    CheckingQueues,
}

enum JobOutput {
    /// The USB printers and the Rongta print queues, read together.
    Enumerated(Result<Vec<UsbPrinter>, String>, Result<Vec<QueueInfo>, String>),
    Device(Box<DeviceOutcome>),
    LogoFiles(String, LogoDraft, Vec<String>),
    #[cfg_attr(not(windows), allow(dead_code))]
    Windows(WindowsOutcome),
    Queue(QueueOutcome),
}

/// The Windows settings of one Rongta print queue, as Windows has them.
#[derive(Clone)]
struct QueueView {
    queue: String,
    /// This user's own print ticket settings (`GetPrinter` level 9, else
    /// the default).
    ticket: rongta_app::queue::QueueSettings,
    /// The queue's default for every user (`GetPrinter` level 8), read
    /// apart so a save for every user is checked against it.
    default: Result<rongta_app::queue::QueueSettings, String>,
    props: Result<rongta_app::printer_props::PrinterProps, String>,
}

impl QueueView {
    /// The print ticket settings of the scope shown: this user's own or the
    /// default for every user.
    fn ticket_for(&self, every_user: bool) -> Result<&rongta_app::queue::QueueSettings, &str> {
        if every_user {
            self.default.as_ref().map_err(String::as_str)
        } else {
            Ok(&self.ticket)
        }
    }
}

/// The Windows queue alone stores these settings. The Settings tab matches
/// the printer selected in the list on the left to its queue by USB port.
/// The tab has no separate queue selector.
#[derive(Default)]
struct QueuePanel {
    /// Remember the port while the printer with unsaved queue edits is disconnected.
    missing_port: Option<String>,
    /// The selected printer's queue (`None`: not read yet, `Ok(None)`: the
    /// printer has no Windows print queue, or no printer is selected).
    queue: Option<Result<Option<String>, String>>,
    /// The printer's other queues on the same port, if Windows has more
    /// than one (the first is shown).
    others: Vec<String>,
    view: Option<Result<QueueView, String>>,
    /// Show and edit the default for every user (true) or this user's own
    /// settings (false).
    every_user: bool,
    /// Changes not written yet: setting id, option name.
    edits: Vec<(&'static str, String)>,
    /// The outcome of the last save, kept in the panel: text and success.
    status: Option<(String, bool)>,
}

impl QueuePanel {
    fn edit(&self, id: &str) -> Option<&str> {
        self.edits
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, o)| o.as_str())
    }

    /// Record `option` for `id`, or forget the change when it is the
    /// queue's `current` option.
    fn set_edit(&mut self, id: &'static str, option: String, current: Option<&str>) {
        self.edits.retain(|(i, _)| *i != id);
        if current != Some(option.as_str()) {
            self.edits.push((id, option));
        }
    }

    fn has_property_edits(&self) -> bool {
        self.edits
            .iter()
            .any(|(id, _)| rongta_app::printer_props::is_printer_property(id))
    }
}

/// What a queue job produced.
struct QueueOutcome {
    /// The port name of the printer the job ran for. The panel takes the
    /// outcome only while that printer is still the one selected.
    port: String,
    /// The printer's queue as read (a refresh only).
    queue: Option<Result<Option<String>, String>>,
    /// The printer's other queues on the same port (a refresh only).
    others: Vec<String>,
    /// The Rongta queues as Windows listed them (the printer list takes
    /// their current names from them too).
    queues: Option<Vec<QueueInfo>>,
    /// The queue a save wrote to (a save only).
    saved: Option<String>,
    view: Option<Result<QueueView, String>>,
    /// Text for the toast and the log, and whether it is a success.
    message: Option<(String, bool)>,
    /// Only matching options from a successful write can be cleared.
    written: Vec<(&'static str, String)>,
}

fn read_queue_view(queue: &str) -> Result<QueueView, String> {
    Ok(QueueView {
        queue: queue.to_string(),
        ticket: rongta_app::queue::read(queue)?,
        default: rongta_app::queue::read_scope(queue, rongta_app::queue::Scope::AllUsers),
        props: rongta_app::printer_props::read(queue),
    })
}

/// The queue the Windows queue settings tab shows for `printer`: its own
/// first queue (by its USB port, never by name), and its other queues on
/// the same port. `None` when the printer has no Windows print queue.
fn queue_of_printer(queues: &[QueueInfo], printer: &UsbPrinter) -> (Option<String>, Vec<String>) {
    let mut names = own_queue_names(queues, printer).into_iter();
    let first = names.next();
    (first, names.collect())
}

/// The printer to select after the printer list was read: the one selected
/// already, else the first one, so the list always marks the printer whose
/// settings are shown. Unsaved edits of a printer that went away are kept
/// (nothing is selected then, and the Settings tab says so) instead of
/// being laid over another printer. `wrongta-tool` keeps its own rule
/// ([`rongta_app::App::refresh`]): with several printers it picks none.
fn printer_to_show(count: usize, selected: Option<usize>, unsaved: bool) -> Option<usize> {
    match selected {
        Some(index) if index < count => Some(index),
        _ if count > 0 && !unsaved => Some(0),
        _ => None,
    }
}

/// The names of the Rongta queues that print to `printer` (by its Windows
/// USB port, never by name), as Windows has them in `queues`.
fn own_queue_names(queues: &[QueueInfo], printer: &UsbPrinter) -> Vec<String> {
    queues_of_printer(queues, printer)
        .into_iter()
        .map(|q| q.name.clone())
        .collect()
}

#[cfg(windows)]
fn list_rongta_queue_infos() -> Result<Vec<QueueInfo>, String> {
    rongta_driver::install::list_queue_infos()
}

#[cfg(not(windows))]
fn list_rongta_queue_infos() -> Result<Vec<QueueInfo>, String> {
    Err("Windows print queues exist only on Windows".into())
}

/// Changes that the queue does not show after a write, read back by this
/// program itself: print ticket settings from the scope written (this
/// user's own, or the queue's default for every user, `GetPrinter` level
/// 8), printer properties from the queue. Nothing is taken on the word of
/// the elevated wrongta-tool.
fn not_taken_in(view: &QueueView, wanted: &[(&'static str, String)], every_user: bool) -> Vec<String> {
    let whose = if every_user {
        "the default for every user"
    } else {
        "your own settings"
    };
    wanted
        .iter()
        .filter_map(|(id, want)| {
            let got = if rongta_app::printer_props::is_printer_property(id) {
                match &view.props {
                    Ok(p) => p.value(id).unwrap_or("(missing)").to_string(),
                    Err(e) => format!("(cannot read it: {e})"),
                }
            } else {
                match view.ticket_for(every_user) {
                    Ok(t) => t.selected(id).unwrap_or("(missing)").to_string(),
                    Err(e) => format!("(cannot read {whose}: {e})"),
                }
            };
            (got != *want).then(|| format!("{id}: asked {want}, {whose} has {got}"))
        })
        .collect()
}

/// Write `edits` (print ticket settings only) for this user.
fn write_queue_for_me(queue: &str, edits: &[(&'static str, String)]) -> Result<(), String> {
    let wanted: Vec<(&str, &str)> = edits.iter().map(|(i, o)| (*i, o.as_str())).collect();
    rongta_app::queue::write(queue, rongta_app::queue::Scope::CurrentUser, &wanted).map(|_| ())
}

fn queue_tool_args(queue: &str, edits: &[(&'static str, String)]) -> Vec<String> {
    let mut args = vec!["queue-settings".to_owned()];
    for (id, option) in edits {
        args.push("--set".to_owned());
        args.push(format!("{id}={option}"));
    }
    // The separator keeps a leading hyphen in the queue name literal.
    args.extend(["--all-users".to_owned(), "--".to_owned(), queue.to_owned()]);
    args
}

/// Save queue changes for every user through the installed command line tool.
fn write_queue_for_everyone(queue: &str, edits: &[(&'static str, String)]) -> Result<(), String> {
    let args = queue_tool_args(queue, edits);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match rongta_app::elevate::run_elevated(&args)? {
        (0, _) => Ok(()),
        (code, exe) => Err(queue_tool_error(code, &exe, &args)),
    }
}

fn queue_tool_error(code: u32, exe: &str, args: &[&str]) -> String {
    fn literal(value: &str) -> String {
        // PowerShell treats some typographic quotes as delimiters, so insert them by code point.
        let mut quoted = String::from("'");
        let mut expression = false;
        for ch in value.chars() {
            match ch {
                '\'' => quoted.push_str("''"),
                '\u{2018}'..='\u{201b}' => {
                    quoted.push_str(&format!("' + [char]{} + '", ch as u32));
                    expression = true;
                }
                _ => quoted.push(ch),
            }
        }
        quoted.push('\'');
        if expression {
            format!("({quoted})")
        } else {
            quoted
        }
    }

    let mut command = format!("& {}", literal(exe));
    for arg in args {
        command.push(' ');
        command.push_str(&literal(arg));
    }
    format!(
        "The queue settings tool exited with code {code}. To see the reason, run this command \
         in PowerShell as administrator.\n\n{command}"
    )
}

/// Open the Windows printer properties of `queue` (printui.dll).
#[cfg(windows)]
fn open_printer_properties(queue: &str) -> Result<(), String> {
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    if queue.contains('"') || queue.chars().any(char::is_control) {
        return Err("this queue name cannot be passed to the printer properties".into());
    }
    let mut buf = [0u16; 260];
    // SAFETY: the buffer holds 260 units.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err("cannot find the Windows system folder".into());
    }
    let system = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
    std::process::Command::new(system.join("rundll32.exe"))
        .args(["printui.dll,PrintUIEntry", "/p", "/n"])
        .arg(queue)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("cannot open the printer properties: {e}"))
}

struct JobDone {
    key: JobKey,
    label: String,
    /// `Err` holds the panic message when the job panicked.
    output: Result<JobOutput, String>,
}

/// Runs jobs on worker threads and collects their results.
struct Jobs {
    tx: Sender<JobDone>,
    rx: Receiver<JobDone>,
    running: HashMap<JobKey, String>,
    /// Jobs that must finish before the program ends, with their threads.
    must_finish: HashMap<JobKey, Option<JoinHandle<()>>>,
    /// Woken when a job finishes.
    repaint: Option<egui::Context>,
    /// Run jobs inline (headless self-check and tests).
    synchronous: bool,
}

impl Jobs {
    fn new(repaint: Option<egui::Context>, synchronous: bool) -> Self {
        let (tx, rx) = channel();
        Jobs {
            tx,
            rx,
            running: HashMap::new(),
            must_finish: HashMap::new(),
            repaint,
            synchronous,
        }
    }

    fn is_running(&self, key: &JobKey) -> bool {
        self.running.contains_key(key)
    }

    fn is_idle(&self) -> bool {
        self.running.is_empty()
    }

    /// Forget a job whose result has arrived.
    fn finished(&mut self, key: &JobKey) {
        self.running.remove(key);
        self.must_finish.remove(key);
    }

    /// The label of a running job that closing the window would cut off.
    fn blocks_closing(&self) -> Option<&str> {
        self.must_finish
            .keys()
            .find_map(|key| self.running.get(key))
            .map(String::as_str)
    }

    /// Start `work` unless a job with the same key is running.
    fn start(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<(), String> {
        self.spawn(key, label, work).map(|_| ())
    }

    /// [`Jobs::start`] for work whose clean-up must run: the window stays
    /// open for it, and the program waits for its thread before it ends.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    fn start_must_finish(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<(), String> {
        let thread = self.spawn(key.clone(), label, work)?;
        self.must_finish.insert(key, thread);
        Ok(())
    }

    fn spawn(
        &mut self,
        key: JobKey,
        label: &str,
        work: impl FnOnce() -> JobOutput + Send + 'static,
    ) -> Result<Option<JoinHandle<()>>, String> {
        if let Some(running) = self.running.get(&key) {
            return Err(format!("{running} is still running; wait for it to finish"));
        }
        let tx = self.tx.clone();
        let repaint = self.repaint.clone();
        let done_key = key.clone();
        let done_label = label.to_string();
        let task = move || {
            let output = catch_unwind(AssertUnwindSafe(work)).map_err(panic_message);
            // The receiver only goes away when the window is closed.
            let _ = tx.send(JobDone {
                key: done_key,
                label: done_label,
                output,
            });
            if let Some(ctx) = repaint {
                ctx.request_repaint();
            }
        };
        let thread = if self.synchronous {
            task();
            None
        } else {
            let thread = std::thread::Builder::new()
                .name("rongta-job".into())
                .spawn(task)
                .map_err(|e| format!("cannot start {label}: {e}"))?;
            Some(thread)
        };
        self.running.insert(key, label.to_string());
        Ok(thread)
    }
}

impl Drop for Jobs {
    /// The window can still go away while such a job runs, for example when
    /// it was started in the frame that closes the window.
    fn drop(&mut self) {
        for thread in self.must_finish.drain().filter_map(|(_, thread)| thread) {
            let _ = thread.join();
        }
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "internal error".to_string())
}

/// Run one device operation (on a worker thread).
///
/// The operation runs on a private [`App`] that knows only `printer`, so
/// the validation and logging in `rongta-app` are reused while the GUI's
/// own state stays on the UI thread.
fn run_device_op(
    kind: BackendKind,
    printer: UsbPrinter,
    timeout: Duration,
    op: DeviceOp,
) -> DeviceOutcome {
    let mut app = App::new(PathBuf::new());
    app.log.clear();
    app.timeout = timeout;
    app.printers = vec![printer.clone()];
    app.selected = Some(0);
    let mut backend = kind.make();
    let backend = backend.as_mut();
    let mut status_query = false;
    let mut applied = None;
    let mut logos = None;
    let mut record_logos = |change, result: Result<(), StoredLogoError>| {
        let status = result.as_ref().map(|_| ()).map_err(ToString::to_string);
        logos = Some(LogoAttempt {
            change,
            failure: result.err(),
        });
        status
    };
    let result = match op {
        DeviceOp::Write(data) => app.write(backend, &data),
        DeviceOp::SendHex(hex) => app.send_hex(backend, &hex),
        DeviceOp::PrintTest(page) => {
            app.test_page = page;
            app.print_test(backend)
        }
        DeviceOp::Initialize => app.initialize(backend),
        DeviceOp::FeedCut { feed, mode } => app.feed_and_cut(backend, feed, mode),
        DeviceOp::SelfTest => app.self_test(backend),
        DeviceOp::Apply(settings) => {
            app.settings = settings.clone();
            let result = app.apply_settings(backend);
            if result.is_ok() {
                applied = Some(AppliedSettings {
                    settings,
                    description: "the profile's mode settings".into(),
                });
            }
            result
        }
        DeviceOp::ApplyGroup(settings, group) => {
            app.settings = settings.clone();
            let result = app.apply_group(backend, group);
            if result.is_ok() {
                use rongta_settings::ConfigGroup;
                let description = match group {
                    ConfigGroup::PaperSave => "the paper-saving settings".into(),
                    ConfigGroup::PrintWidth => format!("the settings for {}", group.label()),
                    _ => format!("the {} settings", group.label()),
                };
                applied = Some(AppliedSettings { settings, description });
            }
            result
        }
        DeviceOp::QueryCounter => app.query_cutter_counter(backend).map(|_| ()),
        DeviceOp::PrintStoredLogo(slot) => app.print_stored_logo(backend, slot),
        DeviceOp::UploadLogos(list) => {
            let result = list
                .to_nv_logos()
                .map_err(StoredLogoError::NotSent)
                .and_then(|images| app.define_stored_logos(backend, &images));
            record_logos(LogoChange::Upload(list), result)
        }
        DeviceOp::ClearLogos => record_logos(LogoChange::Clear, app.clear_stored_logos(backend)),
        DeviceOp::QueryStatus => {
            status_query = true;
            app.query_status(backend).map(|_| ())
        }
        DeviceOp::Logo {
            path,
            paper_width_mm,
        } => {
            logo::escpos_from_file(&path, paper_width_mm).and_then(|data| app.write(backend, &data))
        }
    };
    DeviceOutcome {
        printer,
        result,
        log: app.log,
        status_query,
        status: app.status,
        status_raw: app.status_raw,
        applied,
        logos,
        storage_error: None,
    }
}

/// Backend that returns a list enumerated earlier (on a worker thread), so
/// [`App::refresh`] can apply it on the UI thread.
struct EnumeratedBackend(Vec<UsbPrinter>);

impl Backend for EnumeratedBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(std::mem::take(&mut self.0))
    }
    fn open(&mut self, _printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        Err("device access is not available here".into())
    }
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

pub struct RongtaGui {
    app: App,
    backend: BackendKind,
    jobs: Jobs,
    tab: Tab,
    settings_section: Section,
    /// Which part of the section the Settings tab shows (Serial or Network
    /// for Communication).
    settings_part: Part,
    /// The Network tab's switch on a printer with Wi-Fi: true shows the
    /// Wi-Fi settings, false the Ethernet settings.
    network_wifi: bool,
    /// The tests' stand-in for a printer model with Wi-Fi (None: the model
    /// decides).
    #[cfg_attr(not(test), allow(dead_code))]
    wifi_override: Option<bool>,
    /// The Settings tab shows the Windows queue settings instead of a
    /// section of the saved settings.
    settings_queue_tab: bool,
    logo_drafts: HashMap<String, LogoDraft>,
    /// Leave the saved logo copies and the logos in the printer alone (see
    /// [`logos_unsafe`]).
    logos_blocked: bool,
    // Keep at most one more drop per printer while its files are being read.
    queued_drops: HashMap<String, (Vec<PathBuf>, u32)>,
    pending_logo: Option<LogoConfirmation>,
    /// A configuration group waiting for the user's confirmation.
    pending_group: Option<rongta_settings::ConfigGroup>,
    tools: ToolState,
    toast: Option<Toast>,
    confirm: Option<Confirm>,
    demo: bool,
    windows_output: String,
    ini_path: String,
    /// Include secret settings (Wi-Fi key) in INI exports.
    export_secrets: bool,
    /// Text settings being edited whose current text does not validate:
    /// id -> (text, error). The stored setting keeps its last valid value.
    text_edits: HashMap<&'static str, (String, String)>,
    /// Port whose settings are loaded.
    loaded_port: Option<String>,
    /// Last known port monitor state (`None`: not checked yet).
    #[cfg_attr(not(windows), allow(dead_code))]
    monitor_state: Option<Result<bool, String>>,
    queue_panel: QueuePanel,
    removal_refresh: RemovalRefresh,
    /// The Rongta print queues as Windows listed them at the last refresh
    /// (current names and ports). The printer list names each printer by
    /// these, so a queue renamed in Windows shows its new name after
    /// Refresh.
    windows_queues: Result<Vec<QueueInfo>, String>,
    /// Where the Settings page drew the saved settings and their button
    /// bar in the last frame (`None`: not drawn, e.g. on the Windows queue
    /// settings tab). Kept for the tests.
    #[cfg_attr(not(test), allow(dead_code))]
    settings_layout: Option<SettingsLayout>,
    /// The save buttons drawn in the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    save_buttons: Vec<SaveButtonLayout>,
    /// The Printers heading of the last frame: "Printers", the line and
    /// "Total count: N" (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    printers_heading: Option<[egui::Rect; 3]>,
    /// The settings rows of the last frame: id and whether its control was
    /// enabled (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_rows: Vec<(&'static str, bool)>,
    /// The help column width and whether the controls were stacked under
    /// the help text in the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_columns: Option<(f32, bool)>,
    /// Where the settings area ended and the button bar began in the last
    /// frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_bar_top: Option<f32>,
    /// Whether the shown Settings tab scrolled in the last frame (for the
    /// tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_scrolls: Option<bool>,
    /// The left x of each column of every Current settings section in the
    /// last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    current_settings_columns: Vec<[f32; 3]>,
    /// Each entry of the printer list and the list's width in the last frame
    /// (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    printer_rows: Vec<(egui::Rect, f32)>,
    /// True while the Settings tabs are laid out unseen to measure them:
    /// nothing may start a job then.
    measuring: bool,
    /// The space between the end of the shown tab's settings and the bar in
    /// the last frame (for the tests).
    #[cfg_attr(not(test), allow(dead_code))]
    settings_gap: Option<f32>,
    /// Follow Windows' Text size (off in the headless self-check and tests).
    follow_text_scale: bool,
    /// The text size in whole percent (None until the first frame reads
    /// it), the one applied to the context last, the Windows Text size read
    /// last and when.
    text_size: Option<u32>,
    text_size_applied: Option<u32>,
    windows_text_size: Option<u32>,
    text_scale_read: Option<Instant>,
}

/// One save button as drawn: where it is, the buttons before it in its row,
/// and its fill against a plain button's.
#[derive(Debug, Clone)]
#[cfg_attr(not(test), allow(dead_code))]
struct SaveButtonLayout {
    label: String,
    rect: egui::Rect,
    others: egui::Rect,
    /// The row's spacing between buttons when the save button was added.
    spacing: f32,
    fill: Color32,
    plain_fill: Color32,
}

/// The rectangles of the Settings page's saved settings layout.
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(test), allow(dead_code))]
struct SettingsLayout {
    /// The page area (the central panel's clip rectangle).
    page: egui::Rect,
    /// The scrolling settings area as shown.
    settings: egui::Rect,
    /// The button bar (Send now, Save, Load, Defaults, INI file).
    buttons: egui::Rect,
}

const DROP_LIMIT: usize = 16;

#[derive(Clone, Default)]
struct LogoDraft {
    list: LogoList,
    dirty: bool,
    uncertain: bool,
    load_error: Option<String>,
    file_error: Option<String>,
    previews: Vec<LogoPreview>,
    writing: Option<(JobKey, LogoAction)>,
}

impl LogoDraft {
    fn can_retry_load(&self) -> bool {
        self.load_error.is_some()
            && self.writing.is_none()
            && (!self.dirty || self.list.entries().is_empty())
    }
}

#[derive(Clone)]
struct LogoPreview {
    size: [usize; 2],
    tiles: Vec<egui::TextureHandle>,
}

impl LogoPreview {
    fn new(ctx: &egui::Context, entry: &stored_logos::Entry) -> Self {
        let image = preview_image(entry);
        let [w, h] = image.resolution();
        let side = ctx.input(|input| input.max_texture_side).clamp(1, h);
        let tiles = image.pixels().chunks(w * side).map(|rows| {
            let tile = egui::ColorImage::new([w, rows.len() / w], rows.to_vec());
            ctx.load_texture("Stored logo", tile, egui::TextureOptions::NEAREST)
        }).collect();
        Self { size: [w, h], tiles }
    }
}

struct LogoAttempt {
    change: LogoChange,
    failure: Option<StoredLogoError>,
}

enum LogoChange {
    Upload(LogoList),
    Clear,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogoAction {
    Upload,
    Clear,
}

struct LogoConfirmation {
    printer: UsbPrinter,
    action: LogoAction,
    list: LogoList,
}

fn preview_image(entry: &stored_logos::Entry) -> egui::ColorImage {
    let stride = usize::from(entry.width_bytes);
    let height = (entry.rows.len() / stride).next_multiple_of(8);
    let pixels = entry
        .rows
        .iter()
        .flat_map(|byte| (0..8).map(move |bit| if byte & (0x80 >> bit) == 0 { 255 } else { 0 }));
    let width = stride * 8;
    egui::ColorImage::from_gray_iter(
        [width, height],
        pixels.chain(std::iter::repeat(255)).take(width * height),
    )
}

const LOGOS_BLOCKED: &str = "Wrongta is running as administrator, so it cannot upload or clear logos. The copies are kept in a folder that other programs of this user can change. Close Wrongta and start it normally to manage stored logos.";

/// The logo copies are created, renamed and deleted in the user's profile.
/// With administrator rights, a program that runs without them could redirect
/// that folder and have other files changed. An upload without its copies
/// would leave an outdated list, so all of it is off in that case.
#[cfg(windows)]
fn logos_unsafe() -> bool {
    rongta_app::elevate::shares_profile_with_unelevated().unwrap_or(true)
}

#[cfg(not(windows))]
fn logos_unsafe() -> bool {
    false
}

impl RongtaGui {
    fn prepare_logo_check(&mut self) -> Result<LogoConfirmation, String> {
        if self.app.printers.is_empty() {
            self.app.printers = DemoBackend::new().printers;
            self.backend = BackendKind::Demo;
        }
        if self.app.selected_printer().is_none() {
            self.app.selected = Some(0);
        }
        let printer = self.app.selected_printer().ok_or("Select a printer first.")?;
        let draft = LogoDraft {
            list: LogoList::from_raster("sample.png", 1, vec![0xff; 8])?,
            dirty: true,
            ..Default::default()
        };
        let confirmation = LogoConfirmation {
            printer: printer.clone(),
            action: LogoAction::Upload,
            list: draft.list.clone(),
        };
        self.logo_drafts.insert(printer.port_name.clone(), draft);
        Ok(confirmation)
    }

    fn read_logos(&mut self, port: String, paths: Vec<PathBuf>) {
        self.pending_logo = None;
        let width = self.app.settings.get_u32("paper_width");
        if self.jobs.is_running(&JobKey::LogoFiles(port.clone())) {
            if let std::collections::hash_map::Entry::Vacant(slot) = self.queued_drops.entry(port) {
                slot.insert((paths, width));
            } else {
                self.toast(
                    "Wait for the queued images to load before dropping more files.",
                    false,
                );
            }
            return;
        }
        self.start_logo_read(port, paths, width);
    }

    fn start_logo_read(&mut self, port: String, paths: Vec<PathBuf>, width: u32) {
        let dir = self.app.settings_dir.clone();
        let previous = self.logo_drafts.get(&port).cloned();
        let uncertain = previous.as_ref().is_some_and(|draft| draft.uncertain);
        let previous = previous.filter(|draft| !paths.is_empty() || !draft.can_retry_load());
        let key = JobKey::LogoFiles(port.clone());
        let result = self.jobs.start(key.clone(), "Reading logos", move || {
            let mut draft = previous.unwrap_or_else(|| match stored_logos::load(&dir, &port) {
                Ok(list) => LogoDraft {
                    list,
                    ..Default::default()
                },
                Err(e) => LogoDraft {
                    load_error: Some(format!("Wrongta could not load the saved logos. {e}")),
                    ..Default::default()
                },
            });
            draft.uncertain = uncertain;
            let mut errors = Vec::new();
            for path in paths.into_iter().take(DROP_LIMIT) {
                if !path.is_file() {
                    errors.push("Choose a readable image file.".to_owned());
                    continue;
                }
                let result = path
                    .to_str()
                    .ok_or_else(|| "The image path contains invalid text.".to_owned())
                    .and_then(|path| draft.list.add(path, width));
                match result {
                    Ok(()) => draft.dirty = true,
                    Err(e) => errors.push(e),
                }
            }
            JobOutput::LogoFiles(port, draft, errors)
        });
        if let Err(e) = result {
            self.job_failed(&key, e);
        }
    }

    fn job_failed(&mut self, key: &JobKey, error: String) {
        if let JobKey::LogoFiles(port) = key {
            self.pending_logo = None;
            // Remember the failed load so a bad file cannot restart the job every frame.
            self.queued_drops.remove(port);
            self.logo_drafts.entry(port.clone()).or_insert_with(|| LogoDraft {
                load_error: Some(error.clone()),
                ..Default::default()
            });
        } else if let JobKey::Device(_) = key {
            for draft in self.logo_drafts.values_mut() {
                if let Some((job, action)) = &draft.writing {
                    if job == key {
                        draft.uncertain = true;
                        draft.dirty |= *action == LogoAction::Upload;
                        draft.writing = None;
                    }
                }
            }
        }
        self.report_error(error);
    }

    fn finish_logos(
        &mut self,
        printer: UsbPrinter,
        attempt: LogoAttempt,
        storage_error: Option<String>,
    ) {
        let prefix = if self.is_selected(&printer) {
            String::new()
        } else {
            format!("This result is for {}. ", self.printer_name(&printer))
        };
        let draft = self.logo_drafts.entry(printer.port_name).or_default();
        draft.writing = None;
        if let Some(error) = attempt.failure {
            let possibly_sent = !matches!(error, StoredLogoError::NotSent(_));
            let (action, command) = match attempt.change {
                LogoChange::Upload(_) => {
                    draft.dirty |= possibly_sent;
                    ("upload", "logo upload")
                }
                LogoChange::Clear => ("clear operation", "clear command"),
            };
            draft.uncertain |= possibly_sent;
            let message = match error {
                StoredLogoError::Unconfirmed(_) => format!("The {command} was not confirmed."),
                StoredLogoError::MayHaveSent(_) => format!("The logo {action} failed and the printer's contents are unknown."),
                StoredLogoError::NotSent(_) => format!("The logo {action} failed, and the printer's stored logos are unchanged by this attempt."),
            };
            self.report_error(format!("{prefix}{message} {error}"));
            return;
        }
        draft.uncertain = false;
        let (message, failure) = match attempt.change {
            LogoChange::Upload(list) => {
                draft.dirty = draft.list != list;
                (
                    "The printer accepted the data. Wrongta cannot confirm the result, so print a stored logo to check it.",
                    "save the uploaded logos",
                )
            }
            LogoChange::Clear => {
                *draft = LogoDraft::default();
                (
                    "The printer accepted the data for the clear command. Wrongta cannot confirm the result.",
                    "remove the saved logos",
                )
            }
        };
        draft.load_error = None;
        draft.file_error = storage_error.map(|e| format!("Wrongta could not {failure}. {e}"));
        if let Some(e) = draft.file_error.clone() {
            self.report_error(format!("{prefix}{message} {e}"));
        } else {
            self.report_success(format!("{prefix}{message}"));
        }
    }

    fn confirm_logos(&mut self) {
        let Some(armed) = self.pending_logo.take() else {
            return;
        };
        if self.logos_blocked
            || self.tab != Tab::Settings
            || self.settings_queue_tab
            || self.settings_section != Section::Logo
            || !self.device_ready()
            || self.app.selected_printer() != Some(&armed.printer)
        {
            return;
        }
        let key = JobKey::device(&armed.printer);
        let port = armed.printer.port_name;
        if self.jobs.is_running(&JobKey::LogoFiles(port.clone()))
            || !self
                .logo_drafts
                .get(&port)
                .is_some_and(|draft| draft.writing.is_none() && draft.list == armed.list)
        {
            return;
        }
        let (label, op) = match armed.action {
            LogoAction::Upload if armed.list.check_limits().is_ok() => {
                ("Upload logos", DeviceOp::UploadLogos(armed.list))
            }
            LogoAction::Clear => ("Clear logos", DeviceOp::ClearLogos),
            LogoAction::Upload => return,
        };
        self.start_device_op(label, op);
        if self.jobs.is_running(&key) {
            self.logo_drafts.entry(port).or_default().writing = Some((key, armed.action));
        }
    }

    fn logo_rows(ui: &mut egui::Ui, draft: &mut LogoDraft, enabled: bool) -> bool {
        let count = draft.list.entries().len();
        let mut edit = None;
        for (i, entry) in draft.list.entries().iter().enumerate() {
            if i == draft.previews.len() {
                draft.previews.push(LogoPreview::new(ui.ctx(), entry));
            }
            let preview = &draft.previews[i];
            let [w, h] = preview.size;
            ui.label(format!("Slot {}   {}   {w} x {h} dots", i + 1, entry.name));
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(enabled && i > 0, egui::Button::new("Up"))
                    .clicked()
                {
                    edit = Some((i, LogoList::move_up as fn(&mut LogoList, usize)));
                }
                if ui
                    .add_enabled(enabled && i + 1 < count, egui::Button::new("Down"))
                    .clicked()
                {
                    edit = Some((i, LogoList::move_down));
                }
                if ui
                    .add_enabled(enabled, egui::Button::new("Remove"))
                    .clicked()
                {
                    edit = Some((i, LogoList::remove));
                }
            });
            egui::ScrollArea::both()
                .id_salt(("logo", i))
                .max_height(160.0)
                .min_scrolled_height(8.0)
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for texture in &preview.tiles {
                        ui.image(texture);
                    }
                });
        }
        if let Some((i, apply)) = edit {
            apply(&mut draft.list, i);
            draft.previews.clear();
            draft.dirty = true;
            return true;
        }
        false
    }

    fn stored_logos_ui(&mut self, ui: &mut egui::Ui) {
        ui.strong("Stored logos");
        if self.logos_blocked {
            self.pending_logo = None;
            ui.ctx().input_mut(|input| input.raw.dropped_files.clear());
            ui.label(LOGOS_BLOCKED);
            return;
        }
        let printer = self.app.selected_printer().cloned();
        let port = printer
            .as_ref()
            .map(|p| p.port_name.clone())
            .unwrap_or_default();
        let reading = self.jobs.is_running(&JobKey::LogoFiles(port.clone()));
        let idle = self.device_ready()
            && !self.logo_drafts.get(&port).is_some_and(|draft| draft.writing.is_some());
        let ready = idle && !reading;
        let mut paths = ui
            .ctx()
            .input_mut(|input| std::mem::take(&mut input.raw.dropped_files));
        if paths.len() > DROP_LIMIT {
            paths.truncate(DROP_LIMIT);
            self.toast(
                format!("Wrongta handles only the first {DROP_LIMIT} files in each drop."),
                false,
            );
        }
        let mut paths: Vec<PathBuf> = paths
            .into_iter()
            .map(|file| file.path().to_path_buf())
            .collect();
        ui.horizontal_wrapped(|ui| {
            ui.label("Image file");
            ui.add(
                egui::TextEdit::singleline(&mut self.tools.logo_path)
                    .hint_text("Enter a path or drop files here."),
            );
            if ui
                .add_enabled(
                    ready && !self.tools.logo_path.trim().is_empty(),
                    egui::Button::new("Add image"),
                )
                .clicked()
            {
                paths.push(PathBuf::from(&self.tools.logo_path));
            }
        });
        if !paths.is_empty() && !idle {
            self.toast(
                "Select an idle printer before dropping image files.",
                false,
            );
            paths.clear();
        }
        let loading = reading
            || (printer.is_some() && (!self.logo_drafts.contains_key(&port) || !paths.is_empty()));
        if loading && (!reading || !paths.is_empty()) {
            self.read_logos(port.clone(), paths);
        }
        let enabled = ready && !loading;
        let mut empty = LogoDraft::default();
        let draft = self.logo_drafts.get_mut(&port).unwrap_or(&mut empty);
        if loading {
            ui.label("Wrongta is reading the logos.");
        }
        if let Some(error) = &draft.load_error {
            let retry = ui.horizontal_wrapped(|ui| {
                ui.colored_label(ERROR, error);
                ui.add_enabled(enabled && draft.can_retry_load(), egui::Button::new("Read again"))
                    .clicked()
            }).inner;
            if draft.dirty && !draft.list.entries().is_empty() {
                ui.label("Reading again is disabled because it would discard your changes.");
            }
            if retry {
                self.read_logos(port, Vec::new());
                return;
            }
        }
        if let Some(error) = &draft.file_error {
            ui.colored_label(ERROR, error);
        }
        if draft.writing.is_some() {
            ui.label("Wrongta is waiting for the printer to finish storing the logos.");
        } else if draft.uncertain {
            ui.colored_label(
                ERROR,
                "A previous logo operation did not finish or was not confirmed, so the printer's contents are unknown.",
            );
        }
        if draft.dirty && !draft.uncertain {
            ui.label("These changes have not been uploaded yet.");
        } else if !draft.uncertain && !draft.list.entries().is_empty() && draft.file_error.is_none() {
            ui.label(
                "This list was saved after an earlier upload. The printer may hold other logos if a later upload or clear did not finish, or if another program changed them.",
            );
        }
        if Self::logo_rows(ui, draft, enabled) {
            self.pending_logo = None;
        }
        let limits = draft.list.check_limits();
        if !loading {
            if let Err(reason) = &limits {
                ui.label(reason);
            }
        }
        let mut confirm = false;
        let mut requested = None;
        ui.horizontal_wrapped(|ui| {
            for (label, action, valid) in [
                ("Upload to printer", LogoAction::Upload, limits.is_ok()),
                ("Clear all logos", LogoAction::Clear, true),
            ] {
                if ui
                    .add_enabled(enabled && valid, egui::Button::new(label))
                    .clicked()
                {
                    requested = Some(action);
                }
            }
        });
        if let Some(action) = requested {
            self.pending_logo = printer.map(|printer| LogoConfirmation {
                printer,
                action,
                list: draft.list.clone(),
            });
            ui.ctx().request_repaint();
            return;
        }
        if let Some(armed) = &self.pending_logo {
            ui.label(match armed.action {
                LogoAction::Upload => "Confirm the upload of this list.",
                LogoAction::Clear => "Confirm clearing all logos. Clearing also empties this list and deletes the copies saved on this PC.",
            });
            ui.label(
                "This operation replaces every logo in the printer, including those stored by other programs. \
                 Wrongta cannot save them first. Rongta recommends making at most 10 changes a day. \
                 Keep the printer switched on and Wrongta open until the operation finishes.",
            );
            ui.horizontal_wrapped(|ui| {
                confirm = ui
                    .add_enabled(enabled, egui::Button::new("Confirm"))
                    .clicked();
                if ui.button("Cancel").clicked() {
                    self.pending_logo = None;
                }
            });
        }
        // A close request can arrive in the same frame as confirmation.
        if confirm && !ui.ctx().input(|input| input.viewport().close_requested()) {
            self.confirm_logos();
        }
    }
}

impl RongtaGui {
    pub fn new(cc: &eframe::CreationContext<'_>, demo: bool) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        apply_style(&cc.egui_ctx);
        // The program handles Ctrl+plus, Ctrl+minus and Ctrl+0 itself (the
        // text size rule in docs/ui-readability.md).
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let mut gui = Self::build(demo, Jobs::new(Some(cc.egui_ctx.clone()), false));
        gui.follow_text_scale = true;
        gui
    }

    /// GUI state without a window; jobs run synchronously.
    pub fn headless(demo: bool) -> Self {
        let mut gui = Self::build(demo, Jobs::new(None, true));
        gui.poll_jobs();
        gui
    }

    fn build(demo: bool, jobs: Jobs) -> Self {
        let mut gui = RongtaGui {
            app: App::new(default_settings_dir()),
            backend: if demo {
                BackendKind::Demo
            } else {
                BackendKind::Usb
            },
            jobs,
            tab: Tab::Dashboard,
            settings_section: Section::Base,
            settings_part: Part::All,
            network_wifi: false,
            wifi_override: None,
            settings_queue_tab: false,
            logo_drafts: HashMap::new(),
            // Tests set this themselves, whatever rights they run with.
            logos_blocked: !cfg!(test) && logos_unsafe(),
            queued_drops: HashMap::new(),
            pending_logo: None,
            pending_group: None,
            tools: ToolState::default(),
            toast: None,
            confirm: None,
            demo,
            windows_output: String::new(),
            ini_path: "rongta-settings.ini".into(),
            export_secrets: false,
            text_edits: HashMap::new(),
            loaded_port: None,
            monitor_state: None,
            queue_panel: QueuePanel::default(),
            removal_refresh: RemovalRefresh::Idle,
            windows_queues: Ok(Vec::new()),
            settings_layout: None,
            save_buttons: Vec::new(),
            printers_heading: None,
            settings_rows: Vec::new(),
            settings_columns: None,
            settings_bar_top: None,
            settings_scrolls: None,
            current_settings_columns: Vec::new(),
            printer_rows: Vec::new(),
            measuring: false,
            settings_gap: None,
            follow_text_scale: false,
            text_size: None,
            text_size_applied: None,
            windows_text_size: None,
            text_scale_read: None,
        };
        gui.refresh();
        gui
    }

    // -- Messages -------------------------------------------------------

    fn toast(&mut self, message: impl Into<String>, ok: bool) {
        self.toast = Some(Toast {
            message: message.into(),
            ok,
            at: Instant::now(),
        });
    }

    /// Show an error in the error banner (it stays until dismissed) and keep
    /// it in the Activity log. No toast repeats it.
    fn report_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::error(message.clone()));
        self.app.last_error = Some(message);
    }

    fn report_success(&mut self, message: impl Into<String>) {
        let message = message.into();
        self.app.log.push(LogEntry::success(message.clone()));
        self.toast(message, true);
    }

    // -- Jobs -----------------------------------------------------------

    fn refresh(&mut self) {
        self.pending_logo = None;
        let kind = self.backend;
        if let Err(e) = self.jobs.start(JobKey::Enumerate, "Refresh", move || {
            let printers = kind.make().printers();
            JobOutput::Enumerated(printers, kind.queues())
        }) {
            self.toast(e, false);
        }
    }

    /// Start `op` on the selected printer.
    fn start_device_op(&mut self, label: &str, op: DeviceOp) {
        self.pending_logo = None;
        let invalid = match &op {
            DeviceOp::Apply(_) => !self.text_edits.is_empty(),
            DeviceOp::ApplyGroup(_, group) => !self.group_valid(*group),
            _ => false,
        };
        if invalid {
            self.pending_group = None;
            self.report_error("Correct the fields with errors before sending settings.");
            return;
        }
        let printer = match self.app.require_printer() {
            Ok(p) => p.clone(),
            Err(e) => {
                self.toast(e, false);
                return;
            }
        };
        let (kind, timeout) = (self.backend, self.app.timeout);
        let dir = self.app.settings_dir.clone();
        let result = self.jobs.start(JobKey::device(&printer), label, move || {
            let mut outcome = run_device_op(kind, printer, timeout, op);
            if let (Ok(()), Some(attempt)) = (&outcome.result, &outcome.logos) {
                let port = &outcome.printer.port_name;
                outcome.storage_error = catch_unwind(AssertUnwindSafe(|| match &attempt.change {
                    LogoChange::Upload(list) => stored_logos::save(&dir, port, list).err(),
                    LogoChange::Clear => stored_logos::remove(&dir, port).err(),
                }))
                .unwrap_or_else(|_| Some("The local storage operation stopped unexpectedly.".into()));
            }
            JobOutput::Device(Box::new(outcome))
        });
        if let Err(e) = result {
            self.toast(e, false);
        }
    }

    /// True when an operation on the selected printer is running.
    fn selected_busy(&self) -> bool {
        self.app
            .selected_printer()
            .is_some_and(|p| self.jobs.is_running(&JobKey::device(p)))
    }

    /// True when a device operation can be started now.
    fn device_ready(&self) -> bool {
        self.app.selected_printer().is_some() && !self.selected_busy()
    }

    fn is_selected(&self, printer: &UsbPrinter) -> bool {
        self.app.selected_printer().is_some_and(|p| {
            p.id == printer.id
                && normalize_device_key(&p.path) == normalize_device_key(&printer.path)
        })
    }

    /// Apply the results of finished jobs.
    fn poll_jobs(&mut self) {
        while let Ok(done) = self.jobs.rx.try_recv() {
            self.jobs.finished(&done.key);
            match done.output {
                Ok(output) => self.finish_job(&done.label, output),
                Err(panic) => self.job_failed(&done.key, format!("{} failed: {panic}", done.label)),
            }
            if done.key == JobKey::Enumerate
                && self.removal_refresh == RemovalRefresh::WaitingForEarlierRefresh
            {
                self.removal_refresh = RemovalRefresh::CheckingQueues;
                self.refresh();
            }
        }
    }

    fn finish_job(&mut self, label: &str, output: JobOutput) {
        match output {
            JobOutput::Enumerated(printers, queues) => {
                if let Err(e) = &queues {
                    self.app
                        .log
                        .push(LogEntry::error(format!("Cannot read the Windows print queues: {e}")));
                }
                if let (RemovalRefresh::CheckingQueues, Ok(list)) = (&self.removal_refresh, &queues) {
                    self.removal_refresh = RemovalRefresh::Idle;
                    let deleted = matches!(
                        &self.queue_panel.queue,
                        Some(Ok(Some(shown))) if !list.iter().any(|q| q.name.eq_ignore_ascii_case(shown))
                    );
                    if deleted {
                        self.queue_panel = QueuePanel::default();
                    }
                }
                self.windows_queues = queues;
                match printers {
                    Ok(printers) => self.printers_read(label, printers),
                    Err(e) => self.report_error(format!("{label} failed: {e}")),
                }
            }
            JobOutput::LogoFiles(port, draft, errors) => {
                self.pending_logo = None;
                self.logo_drafts.insert(port.clone(), draft);
                if let Some((paths, width)) = self.queued_drops.remove(&port) {
                    self.start_logo_read(port, paths, width);
                }
                let mut errors = errors.into_iter();
                if let Some(first) = errors.next() {
                    if errors.len() == 0 {
                        self.report_error(first);
                    } else {
                        let count = errors.len() + 1;
                        self.report_error(format!(
                            "Wrongta could not add {count} files. {first} See the activity log for the remaining errors."
                        ));
                        self.app.log.extend(errors.map(LogEntry::error));
                    }
                }
            }
            JobOutput::Device(outcome) => self.finish_device_op(label, *outcome),
            JobOutput::Windows(outcome) => self.finish_windows_task(outcome),
            JobOutput::Queue(outcome) => self.finish_queue_job(outcome),
        }
    }

    /// Take a fresh printer list.
    fn printers_read(&mut self, label: &str, printers: Vec<UsbPrinter>) {
        let armed_printer = self.pending_group.and_then(|_| self.app.selected_printer().cloned());
        let queue_edits = !self.queue_panel.edits.is_empty();
        let profile_edits = self.app.has_unsaved_changes();
        // App::refresh selects a lone printer when there is no selection and
        // no pending work. Include queue edits in that decision for this call.
        if queue_edits {
            self.app.dirty = true;
        }
        let result = self.app.refresh(&mut EnumeratedBackend(printers));
        self.app.dirty = profile_edits;
        if let Err(e) = result {
            self.report_error(format!("{label} failed: {e}"));
        }
        // Only the original port can recover a disconnected printer's queue edits.
        if self.app.selected.is_none() {
            let returning = self.queue_panel.missing_port.as_ref().and_then(|port| {
                self.app.printers.iter().position(|p| &p.port_name == port)
            });
            let count = self.app.printers.len();
            if let Some(index) = printer_to_show(count, returning, profile_edits || queue_edits) {
                if profile_edits {
                    // The returning printer still has its edited profile in memory.
                    self.app.selected = Some(index);
                } else {
                    self.app.select(index);
                }
            }
        }
        if armed_printer.is_some_and(|printer| !self.is_selected(&printer)) {
            self.pending_group = None;
        }
        self.selection_changed();
        // The Windows queue settings tab shows the selected printer's queue
        // as Windows lists it now: read it again when that changed (a queue
        // renamed, added or removed), unless it has unsaved edits.
        let stale = match (&self.queue_panel.queue, &self.windows_queues) {
            (Some(Ok(shown)), Ok(queues)) => {
                let now: Option<String> = self
                    .app
                    .selected_printer()
                    .and_then(|p| queue_of_printer(queues, p).0);
                shown.as_ref() != now.as_ref() && self.queue_panel.edits.is_empty()
            }
            _ => false,
        };
        if stale {
            self.queue_panel = QueuePanel::default();
        }
    }

    /// The names of the Rongta queues of `printer` at the last refresh.
    fn queues_of(&self, printer: &UsbPrinter) -> Vec<String> {
        match &self.windows_queues {
            Ok(queues) => own_queue_names(queues, printer),
            Err(_) => Vec::new(),
        }
    }

    /// How the list names `printer`: its Windows queue names, else its model
    /// and serial number.
    fn printer_name(&self, printer: &UsbPrinter) -> String {
        let queues = self.queues_of(printer);
        if queues.is_empty() {
            format!(
                "{} {}",
                printer.model.as_deref().unwrap_or("Rongta"),
                printer.serial.as_deref().unwrap_or(&printer.port_name)
            )
        } else {
            queues.join(", ")
        }
    }

    fn finish_device_op(&mut self, label: &str, outcome: DeviceOutcome) {
        self.app.log.extend(outcome.log);
        if let Some(attempt) = outcome.logos {
            self.finish_logos(
                outcome.printer,
                attempt,
                outcome.storage_error,
            );
            return;
        }
        let current = self.is_selected(&outcome.printer);
        if outcome.status_query && current {
            self.app.status = outcome.status;
            self.app.status_raw = outcome.status_raw;
        }
        match outcome.result {
            Ok(()) => match outcome.applied {
                Some(AppliedSettings { settings, description }) if current => {
                    let qualifier = if settings != self.app.settings || !self.text_edits.is_empty() {
                        " as they were when sending began"
                    } else {
                        ""
                    };
                    self.report_success(format!("The printer received {description}{qualifier}."));
                }
                Some(applied) => {
                    let message = format!(
                        "{} received {}.",
                        self.printer_name(&outcome.printer),
                        applied.description
                    );
                    self.app.log.push(LogEntry::info(message.clone()));
                    self.toast(message, true);
                }
                None => self.toast(format!("{label}: done"), true),
            },
            Err(e) => self.report_error(format!("{label} failed: {e}")),
        }
    }

    fn finish_windows_task(&mut self, outcome: WindowsOutcome) {
        if let Some(output) = outcome.output {
            self.windows_output = output;
        }
        if let Some(state) = outcome.monitor {
            self.monitor_state = Some(state);
        }
        if outcome.removal_finished && self.jobs.is_running(&JobKey::Enumerate) {
            self.removal_refresh = RemovalRefresh::WaitingForEarlierRefresh;
        } else if outcome.registry_changed {
            if outcome.removal_finished {
                self.removal_refresh = RemovalRefresh::CheckingQueues;
            }
            self.refresh();
        }
        if !outcome.ok {
            self.report_error(outcome.message);
        } else if !outcome.quiet {
            self.report_success(outcome.message);
        }
    }

    // -- Selection and settings storage ---------------------------------

    /// Ask before switching away from unsaved edits.
    fn request_select(&mut self, index: usize) {
        if self.app.selected == Some(index) || index >= self.app.printers.len() {
            return;
        }
        // Unsaved saved-settings edits or unsaved Windows queue settings
        // edits: the queue tab follows the selection, so both ask first.
        if self.app.has_unsaved_changes() || !self.queue_panel.edits.is_empty() {
            let printer = &self.app.printers[index];
            self.confirm = Some(Confirm::SwitchPrinter(
                printer.port_name.clone(),
                self.printer_name(printer),
            ));
        } else {
            self.select_printer(index);
        }
    }

    /// Select a printer, discarding unsaved edits.
    fn select_printer(&mut self, index: usize) {
        self.app.select(index);
        self.selection_changed();
    }

    /// Reset the per-printer state when a different printer is selected.
    /// The settings come from this program's own saved settings only: the
    /// legacy store HKLM\SOFTWARE\wrongta\Ports is neither read nor written.
    fn selection_changed(&mut self) {
        self.pending_logo = None;
        let port = self.app.selected_printer().map(|p| p.port_name.clone());
        if port == self.loaded_port {
            return;
        }
        self.clear_setting_edits();
        if port.is_none() && !self.queue_panel.edits.is_empty() {
            self.queue_panel.missing_port = self.loaded_port.take();
            return;
        }
        if port.is_none() || self.queue_panel.missing_port.take() != port {
            self.queue_panel = QueuePanel::default();
        }
        self.loaded_port = port;
        self.report_load_warnings();
    }

    fn clear_setting_edits(&mut self) {
        self.pending_group = None;
        self.text_edits.clear();
    }

    fn reset_settings(&mut self) {
        self.app.reset_settings();
        self.clear_setting_edits();
    }

    fn edit_setting(&mut self, id: &'static str, value: SettingValue) -> Result<(), String> {
        if self.pending_group.is_some_and(|group| group.ids().contains(&id)) {
            self.pending_group = None;
        }
        self.app.set_setting(id, value)
    }

    fn group_valid(&self, group: rongta_settings::ConfigGroup) -> bool {
        group.ids().iter().all(|id| !self.text_edits.contains_key(*id))
    }

    /// Reload the stored settings of the selected printer.
    fn reload_settings(&mut self) {
        let Ok(port) = self.app.require_printer().map(|p| p.port_name.clone()) else {
            return;
        };
        let (settings, source) = match self.app.load_profile(&port) {
            Some(p) => (self.app.take_profile(p), "saved settings"),
            None => match self.app.load_default_profile() {
                Some(p) => (self.app.take_profile(p), "default profile"),
                None => {
                    self.app.load_warnings.clear();
                    (PrinterSettings::default(), "defaults")
                }
            },
        };
        self.app.settings = settings;
        self.app.dirty = false;
        self.clear_setting_edits();
        self.loaded_port = Some(port.clone());
        if self.app.load_warnings.is_empty() {
            self.toast(format!("Loaded the {source} for {port}"), true);
        } else {
            self.report_load_warnings();
        }
    }

    /// Tell the user that some saved values could not be loaded.
    fn report_load_warnings(&mut self) {
        let n = self.app.load_warnings.len();
        if n > 0 {
            self.toast(
                format!(
                    "{n} saved setting(s) could not be loaded and use their defaults; see \
                     Activity"
                ),
                false,
            );
        }
    }

    /// Save the settings of the selected printer (this program's INI only).
    /// Returns false when nothing was saved.
    fn save_settings(&mut self) -> bool {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before saving.");
            return false;
        }
        if let Err(e) = self.app.require_printer().map(|_| ()) {
            self.report_error(e);
            return false;
        }
        if let Err(e) = self.app.save_settings() {
            self.report_error(format!("Save failed: {e}"));
            return false;
        }
        self.report_success("Settings saved");
        true
    }

    // -- Drawing --------------------------------------------------------

    /// The text size rule (docs/ui-readability.md). At the first frame: the
    /// remembered value, else Windows' Text size (a bad file is logged and
    /// falls back to Windows'). Every 2 seconds Windows' Text size is read
    /// again (no allocation); a change applies on top of the current value.
    fn follow_windows_text_size(&mut self, ctx: &egui::Context) {
        let due = self
            .text_scale_read
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2));
        if due {
            self.text_scale_read = Some(Instant::now());
            let windows = windows_text_size(read_text_scale_percent());
            match (self.text_size, self.windows_text_size) {
                (None, _) => {
                    self.windows_text_size = Some(windows);
                    let start = match load_text_size(&self.app.settings_dir) {
                        Ok(Some(p)) => p,
                        Ok(None) => windows,
                        Err(e) => {
                            self.app.log.push(LogEntry::error(format!(
                                "Text size: the remembered value {e}. Using the Windows Text size \
                                 ({windows}%)."
                            )));
                            windows
                        }
                    };
                    self.text_size = Some(start);
                }
                (Some(current), Some(old)) if old != windows => {
                    self.windows_text_size = Some(windows);
                    let next = text_size_after_windows_change(current, old, windows);
                    self.app.log.push(LogEntry::info(format!(
                        "Windows Text size changed from {old}% to {windows}%: text size {current}% -> {next}%"
                    )));
                    self.set_text_size(next);
                }
                (Some(_), None) => self.windows_text_size = Some(windows),
                _ => {}
            }
        }
        ctx.request_repaint_after(Duration::from_secs(2));
    }

    /// Set and remember the text size (only when it changed). A write
    /// failure is logged, never fatal.
    fn set_text_size(&mut self, percent: u32) {
        let percent = clamp_text_size(percent);
        if self.text_size == Some(percent) {
            return;
        }
        self.text_size = Some(percent);
        if let Err(e) = save_text_size(&self.app.settings_dir, percent) {
            self.app.log.push(LogEntry::error(format!(
                "Text size: cannot remember {percent}% in {}: {e}",
                self.app.settings_dir.join(TEXT_SIZE_FILE).display()
            )));
        }
    }

    /// The text size control's buttons and keys.
    fn text_size_key(&mut self, key: TextSizeKey) {
        let windows = self.windows_text_size.unwrap_or(100);
        let current = self.text_size.unwrap_or(windows);
        self.set_text_size(text_size_after_key(current, key, windows));
    }

    /// Ctrl+plus (or Ctrl+=), Ctrl+minus and Ctrl+0, taken before egui sees
    /// them.
    fn text_size_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::gui_zoom::kb_shortcuts::{ZOOM_IN, ZOOM_IN_SECONDARY, ZOOM_OUT, ZOOM_RESET};
        let (reset, larger, smaller) = ctx.input_mut(|i| {
            let reset = i.consume_shortcut(&ZOOM_RESET);
            let larger = i.consume_shortcut(&ZOOM_IN) | i.consume_shortcut(&ZOOM_IN_SECONDARY);
            let smaller = i.consume_shortcut(&ZOOM_OUT);
            (reset, larger, smaller)
        });
        if reset {
            self.text_size_key(TextSizeKey::Windows);
        } else {
            if larger {
                self.text_size_key(TextSizeKey::Larger);
            }
            if smaller {
                self.text_size_key(TextSizeKey::Smaller);
            }
        }
    }

    /// The top bar's "Text size: N% [-] [+]" (drawn right to left).
    fn text_size_control(&mut self, ui: &mut egui::Ui) {
        let windows = self.windows_text_size.unwrap_or(100);
        let current = self.text_size.unwrap_or(windows);
        if ui
            .add_enabled(current < TEXT_SIZE_MAX, egui::Button::new("+").small())
            .on_hover_text("Larger text (Ctrl+plus)")
            .clicked()
        {
            self.text_size_key(TextSizeKey::Larger);
        }
        if ui
            .add_enabled(current > TEXT_SIZE_MIN, egui::Button::new("-").small())
            .on_hover_text("Smaller text (Ctrl+minus)")
            .clicked()
        {
            self.text_size_key(TextSizeKey::Smaller);
        }
        ui.label(format!("Text size: {current}%")).on_hover_text(format!(
            "Remembered when the program restarts. Ctrl+0 returns to the Windows Text size \
             ({windows}%). A change of the Windows Text size applies on top of this value."
        ));
    }

    /// A save button matches the size and spacing of the other buttons in its
    /// row. Only the accent fill and bold white label identify it as a primary
    /// action. A disabled button keeps its shape and appears disabled.
    fn save_button(&mut self, ui: &mut egui::Ui, enabled: bool, label: &str, hint: &str) -> bool {
        let others = ui.min_rect();
        let spacing = ui.spacing().item_spacing.x;
        let fill = ui.visuals().selection.bg_fill;
        let plain_fill = ui.visuals().widgets.inactive.weak_bg_fill;
        let text = RichText::new(label).strong().color(Color32::WHITE);
        let response = ui
            .add_enabled(enabled, egui::Button::new(text).fill(fill))
            .on_hover_text(hint);
        self.save_buttons.push(SaveButtonLayout {
            label: label.to_string(),
            rect: response.rect,
            others,
            spacing,
            fill,
            plain_fill,
        });
        response.clicked()
    }

    fn draw(&mut self, root: &mut egui::Ui) {
        self.save_buttons.clear();
        let body = root
            .ctx()
            .global_style()
            .text_styles
            .get(&egui::TextStyle::Body)
            .map(|f| f.size);
        if body != Some(TEXT_BODY) {
            apply_style(root.ctx());
        }
        if self.follow_text_scale {
            self.follow_windows_text_size(root.ctx());
        }
        self.text_size_shortcuts(root.ctx());
        if self.text_size != self.text_size_applied {
            if let Some(percent) = self.text_size {
                root.ctx().set_zoom_factor(percent as f32 / 100.0);
            }
            self.text_size_applied = self.text_size;
        }

        egui::Panel::top("top").show(root, |ui| {
            ui.horizontal(|ui| {
                ui.heading(APP_TITLE);
                if self.demo {
                    ui.label(RichText::new("DEMO").color(ACCENT).strong());
                }
                if !self.jobs.is_idle() {
                    ui.separator();
                    ui.spinner();
                    let mut running: Vec<&str> =
                        self.jobs.running.values().map(String::as_str).collect();
                    running.sort_unstable();
                    ui.label(RichText::new(running.join(", ")).weak());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let enumerating = self.jobs.is_running(&JobKey::Enumerate);
                    if ui
                        .add_enabled(!enumerating, egui::Button::new("Refresh"))
                        .clicked()
                    {
                        self.refresh();
                    }
                    if let Some(p) = self.app.selected_printer() {
                        ui.label(
                            RichText::new(p.model.clone().unwrap_or_else(|| "Printer".into()))
                                .strong(),
                        );
                    }
                    ui.separator();
                    self.text_size_control(ui);
                });
            });
            // This gap separates the title row from the tab row.
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for tab in Tab::ALL {
                    ui.selectable_value(&mut self.tab, tab, tab.label());
                }
            });
        });

        egui::Panel::left("printers")
            .resizable(true)
            .default_size(270.0)
            .show(root, |ui| {
                ui.add_space(6.0);
                // The printer count appears beside the list heading, separated
                // by a thin vertical line in the dim separator colour.
                // The window title omits the count.
                ui.horizontal(|ui| {
                    let title = ui.label(RichText::new("Printers").strong());
                    let line = ui.add(egui::Separator::default().vertical().spacing(HEADING_LINE_SPACE));
                    let count = ui.label(
                        RichText::new(format!("Total count: {}", self.app.printers.len())).weak(),
                    );
                    self.printers_heading = Some([title.rect, line.rect, count.rect]);
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        if self.app.printers.is_empty() {
                            ui.label(RichText::new("No USB printer found").weak());
                        } else if self.app.selected.is_none() {
                            ui.label(RichText::new("Select a printer").weak());
                        }
                        let selected = self.app.selected;
                        let style = ui.style().clone();
                        let items: Vec<(usize, egui::text::LayoutJob)> = self
                            .app
                            .printers
                            .iter()
                            .enumerate()
                            .map(|(index, printer)| {
                                (index, printer_label(&style, printer, &self.queues_of(printer)))
                            })
                            .collect();
                        let mut clicked = None;
                        // All entries span the column so the selection fills
                        // its width. The grow atom on the right keeps the text
                        // aligned to the left.
                        let width = ui.available_width();
                        let mut rows = Vec::new();
                        for (index, text) in items {
                            let entry = egui::Button::selectable(selected == Some(index), text)
                                .right_text("")
                                .min_size(egui::vec2(width, 0.0));
                            let response = ui.add(entry);
                            rows.push((response.rect, width));
                            if response.clicked() {
                                clicked = Some(index);
                            }
                        }
                        self.printer_rows = rows;
                        if let Some(index) = clicked {
                            self.request_select(index);
                        }
                    });
                ui.separator();
                ui.label(RichText::new("Windows ports").strong());
                egui::ScrollArea::vertical()
                    .id_salt("ports")
                    .show(ui, |ui| {
                        if let Err(e) = &self.windows_queues {
                            error_ui(ui, &format!("Cannot read the queues: {e}"));
                        }
                        for p in &self.app.printers {
                            ui.label(RichText::new(port_line(p, &self.queues_of(p))).monospace().small());
                        }
                    });
            });

        egui::CentralPanel::default().show(root, |ui| {
            if let Some(error) = self.app.last_error.clone() {
                ui.horizontal(|ui| {
                    error_ui(ui, &error);
                    if ui.small_button("dismiss").clicked() {
                        self.app.last_error = None;
                    }
                });
                ui.separator();
            }
            if self.tab != Tab::Settings {
                self.pending_logo = None;
            }
            match self.tab {
                Tab::Dashboard => self.dashboard(ui),
                Tab::Settings => self.settings_page(ui),
                Tab::Tools => self.tools_page(ui),
                Tab::Status => self.status_page(ui),
                Tab::Windows => self.windows_page(ui),
                Tab::Log => self.log_page(ui),
            }
        });

        let ctx = root.ctx().clone();
        self.confirm_dialog(&ctx);
        self.toast_area(&ctx);
    }

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(confirm) = self.confirm.clone() else {
            return;
        };
        // 0 = cancel, 1 = primary, 2 = secondary.
        let mut choice: Option<u8> = None;
        // Unsaved Windows queue settings: saved only by their own Save
        // button (a job that may ask for administrator rights), so this
        // dialog offers no "Save, then switch" for them.
        let queue_edits = !self.queue_panel.edits.is_empty();
        let settings_edits = self.app.has_unsaved_changes();
        let edited_queue = match &self.queue_panel.view {
            Some(Ok(view)) => view.queue.clone(),
            _ => "the queue".to_string(),
        };
        let response = egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            match &confirm {
                Confirm::SwitchPrinter(_, name) => {
                    ui.heading("Unsaved changes");
                    if settings_edits || !queue_edits {
                        ui.label(format!(
                            "The settings have unsaved changes. Switching to {name} loads its \
                             settings and discards the changes unless you save them first."
                        ));
                    }
                    if queue_edits {
                        ui.label(format!(
                            "The Windows queue settings of {edited_queue} have unsaved changes. \
                             Switching to {name} shows its own queue and discards them. To keep \
                             them, press Cancel and save them with the Save button at the bottom \
                             of the Windows queue settings tab."
                        ));
                    }
                }
                Confirm::RemoveQueues => {
                    ui.heading("Remove Rongta printers");
                    ui.label(
                        "Delete every Windows print queue that uses a Rongta driver? Print \
                         jobs waiting in those queues are lost.",
                    );
                }
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| match &confirm {
                Confirm::SwitchPrinter(..) => {
                    if !queue_edits
                        && ui
                            .add_enabled(self.text_edits.is_empty(), egui::Button::new("Save, then switch"))
                            .clicked()
                    {
                        choice = Some(1);
                    }
                    if ui.button("Discard changes").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
                Confirm::RemoveQueues => {
                    if ui.button("Remove").clicked() {
                        choice = Some(1);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(0);
                    }
                }
            });
        });
        if choice.is_none() && response.should_close() {
            choice = Some(0);
        }
        let Some(choice) = choice else { return };
        self.confirm = None;
        match (confirm, choice) {
            (Confirm::SwitchPrinter(port, name), 1 | 2) => {
                // "Save, then switch" never drops unsaved queue edits.
                if choice == 1 && (queue_edits || !self.save_settings()) {
                    return;
                }
                match self.app.printers.iter().position(|p| p.port_name == port) {
                    Some(index) => self.select_printer(index),
                    None => self.toast(format!("{name} is no longer connected"), false),
                }
            }
            (Confirm::RemoveQueues, 1) => self.remove_queues(),
            _ => {}
        }
    }

    fn toast_area(&mut self, ctx: &egui::Context) {
        let Some(toast) = &self.toast else { return };
        if toast.at.elapsed() > Duration::from_secs(6) {
            self.toast = None;
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        let color = if toast.ok { SUCCESS } else { ERROR };
        egui::Area::new(egui::Id::unique("toast"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-18.0, -18.0])
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(520.0);
                    ui.colored_label(color, &toast.message);
                });
            });
    }

    // -- Dashboard ------------------------------------------------------

    /// As elsewhere in the program, the Dashboard Port row shows the USB port
    /// and Windows printer name, for example "USB003  ReceiptPrinter_2".
    /// The generated port name remains the internal printer key.
    fn identity_rows(&self) -> Vec<(&'static str, String)> {
        let port = self
            .app
            .selected_printer()
            .map(|p| port_line(p, &self.queues_of(p)));
        self.app
            .identity_lines()
            .into_iter()
            .map(|(label, value)| match (&port, label) {
                (Some(port), "Port") => (label, port.clone()),
                _ => (label, value),
            })
            .collect()
    }

    fn dashboard(&mut self, ui: &mut egui::Ui) {
        if self.queue_panel.queue.is_none() && !self.jobs.is_running(&JobKey::Queue) {
            self.queue_refresh();
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Dashboard");
            let Some(printer) = self.app.selected_printer() else {
                ui.label(if self.app.printers.is_empty() {
                    "Connect a Rongta USB printer and press Refresh."
                } else {
                    "Select a printer in the list on the left."
                });
                return;
            };
            if printer.serial_conflict {
                warning_ui(
                    ui,
                    "Duplicate serial number",
                    "Another connected printer reports the same serial number. This printer \
                     is identified by its USB port; keep it plugged into the same port.",
                );
            }
            ui.add_space(4.0);
            egui::Grid::new("identity")
                .num_columns(2)
                .spacing([24.0, 4.0])
                .show(ui, |ui| {
                    for (label, value) in self.identity_rows() {
                        ui.label(RichText::new(label).strong());
                        ui.label(RichText::new(value).monospace());
                        ui.end_row();
                    }
                });
            ui.add_space(10.0);
            let ready = self.device_ready();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Test page"))
                    .clicked()
                {
                    let page = self.app.test_page.clone();
                    self.start_device_op("Test page", DeviceOp::PrintTest(page));
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Initialize"))
                    .clicked()
                {
                    self.start_device_op("Initialize", DeviceOp::Initialize);
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Feed + cut"))
                    .clicked()
                {
                    self.start_device_op(
                        "Feed + cut",
                        DeviceOp::FeedCut {
                            feed: 3,
                            mode: CutMode::Partial,
                        },
                    );
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Query status"))
                    .clicked()
                {
                    self.start_device_op("Query status", DeviceOp::QueryStatus);
                    self.tab = Tab::Status;
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Self test"))
                    .clicked()
                {
                    self.start_device_op("Self test", DeviceOp::SelfTest);
                }
                if self.selected_busy() {
                    ui.spinner();
                }
            });
            ui.add_space(10.0);
            ui.separator();
            ui.label(RichText::new("Current settings").strong());
            self.current_settings_columns = current_settings_table(ui, &self.app);
            ui.add_space(6.0);
            ui.label(RichText::new("Windows queue settings").strong());
            match &self.queue_panel.view {
                Some(Ok(view)) => {
                    ui.label(RichText::new(view.queue.as_str()).weak());
                    for f in &view.ticket.features {
                        let selected = view.ticket.selected(f.id).unwrap_or("");
                        ui.horizontal(|ui| {
                            ui.label(format!("{:<24}", f.id));
                            ui.label(f.option_label(selected));
                        });
                    }
                    match &view.props {
                        Ok(props) => {
                            for (id, value) in &props.values {
                                ui.horizontal(|ui| {
                                    ui.label(format!("{id:<24}"));
                                    ui.label(rongta_app::printer_props::value_label(value));
                                });
                            }
                        }
                        Err(e) => {
                            error_ui(ui, e.as_str());
                        }
                    }
                }
                Some(Err(e)) => {
                    error_ui(ui, e.as_str());
                }
                None => match &self.queue_panel.queue {
                    Some(Err(e)) => {
                        ui.label(RichText::new(e.as_str()).weak());
                    }
                    Some(Ok(None)) => {
                        ui.label(RichText::new("This printer has no Windows print queue.").weak());
                    }
                    _ => {
                        ui.spinner();
                    }
                },
            }
        });
    }

    // -- Settings -------------------------------------------------------

    fn settings_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        match self.app.selected_printer() {
            Some(p) => {
                // The same text as the printer's line in the list.
                let text = printer_label(ui.style(), p, &self.queues_of(p));
                ui.horizontal(|ui| {
                    ui.label("Printer:");
                    ui.label(text);
                });
            }
            None => {
                warning_ui(
                    ui,
                    "No printer is selected",
                    "These are the default settings, not a printer's. Select a printer in the \
                     list on the left.",
                );
            }
        }
        ui.horizontal_wrapped(|ui| {
            for (section, part) in settings_tabs() {
                let on = !self.settings_queue_tab
                    && self.settings_section == section
                    && self.settings_part == part;
                if ui.selectable_label(on, tab_label(section, part)).clicked() {
                    self.settings_section = section;
                    self.settings_part = part;
                    self.settings_queue_tab = false;
                }
            }
            // Windows stores the queue settings separately from the saved
            // settings, so they have their own tab.
            if ui
                .selectable_label(self.settings_queue_tab, "Windows queue settings")
                .clicked()
            {
                self.settings_queue_tab = true;
            }
        });
        ui.separator();
        self.settings_layout = None;
        // The button bar sits directly below each tab's own settings, on the
        // Windows queue settings tab as well. This is the most height the
        // settings may take before the area scrolls.
        if self.settings_queue_tab || self.settings_section != Section::Logo {
            self.pending_logo = None;
        }
        let height = self.settings_room(ui);
        if self.settings_queue_tab {
            let area = egui::ScrollArea::vertical()
                .id_salt("queue_settings_area")
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    // Never wider than the page: set_max_width(CONTENT_MAX) alone widened
                    // the area past a narrow window, so its text ran off the edge.
                    ui.set_max_width(ui.available_width().min(CONTENT_MAX));
                    self.queue_panel_body(ui)
                });
            self.settings_scrolls = Some(area.content_size.y > area.inner_rect.height() + 0.5);
        self.settings_gap = Some(ui.cursor().top() - (area.inner_rect.min.y + area.content_size.y));
            self.settings_bar_top = Some(ui.cursor().top());
            if let Some((every_user, queue)) = area.inner {
                ui.separator();
                self.queue_bar_ui(ui, every_user, &queue);
            }
            return;
        }
        let page = ui.clip_rect();
        let area = egui::ScrollArea::vertical()
            .id_salt("settings_area")
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| self.settings_fields(ui));
        self.settings_scrolls = Some(area.content_size.y > area.inner_rect.height() + 0.5);
        self.settings_gap = Some(ui.cursor().top() - (area.inner_rect.min.y + area.content_size.y));
        // What the area shows: it shrinks to the settings, while egui reports
        // inner_rect at the area's full allowed height.
        let settings = egui::Rect::from_min_size(
            area.inner_rect.min,
            egui::vec2(area.inner_rect.width(), area.content_size.y.min(area.inner_rect.height())),
        );
        self.settings_bar_top = Some(ui.cursor().top());
        ui.separator();
        let ini = ui.horizontal(|ui| self.ini_buttons(ui)).response.rect;
        let main = ui.horizontal(|ui| self.settings_buttons(ui)).response.rect;
        self.settings_layout = Some(SettingsLayout {
            page,
            settings,
            buttons: main.union(ini),
        });
    }

    /// One setting: its name with its tags in parentheses and its help in
    /// the left column, its control in the right one (or under the text when
    /// stacked). Recorded in settings_rows for the tests.
    fn setting_row(
        &mut self,
        ui: &mut egui::Ui,
        def: &'static SettingDef,
        left: f32,
        right: f32,
        stacked: bool,
    ) {
        // Not supported on the RP332: the control is shown disabled and
        // the help text gives the reason.
        let supported = !matches!(def.apply, rongta_settings::Apply::Unsupported);
        // The first line shows the setting name immediately followed by its
        // tags in parentheses. The second line shows the help text.
        let text = |ui: &mut egui::Ui| {
            let name = setting_name_job(ui.style(), def);
            ui.label(name);
            ui.label(def.help);
        };
        let column = egui::Layout::top_down(egui::Align::Min);
        let mut enabled = false;
        if stacked {
            ui.allocate_ui_with_layout(egui::vec2(left, 0.0), column, |ui| {
                ui.set_width(left);
                text(ui);
                ui.add_enabled_ui(supported, |ui| {
                    enabled = ui.is_enabled();
                    self.setting_widget(ui, def);
                });
            });
        } else {
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(egui::vec2(left, 0.0), column, |ui| {
                    ui.set_width(left);
                    text(ui);
                });
                ui.add_space(COLUMN_GAP);
                ui.allocate_ui_with_layout(egui::vec2(right, 0.0), column, |ui| {
                    ui.set_width(right);
                    ui.add_enabled_ui(supported, |ui| {
                        enabled = ui.is_enabled();
                        self.setting_widget(ui, def);
                    });
                });
            });
        }
        self.settings_rows.push((def.id, enabled));
        ui.add_space(14.0);
    }

    /// Whether the selected printer has Wi-Fi: only a model the program knows
    /// has it (model_has_wifi), never assumed.
    fn wifi_capable(&self) -> bool {
        self.wifi_override.unwrap_or_else(|| {
            model_has_wifi(self.app.selected_printer().and_then(|p| p.model.as_deref()))
        })
    }

    /// The maximum settings height leaves room for the INI row and the main
    /// button row with its save button. The area fits each tab's settings so
    /// the bar sits directly below them and moves between tabs. The area
    /// scrolls only when the settings exceed the available space.
    fn settings_room(&self, ui: &egui::Ui) -> f32 {
        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        let bottom = ui.clip_rect().bottom().min(ui.ctx().content_rect().bottom());
        (bottom - ui.cursor().top() - (row + row + BAR_MARGIN)).max(SETTINGS_AREA_MIN)
    }

    /// The saved settings' main buttons: Send now, Save, Load, Defaults.
    fn settings_buttons(&mut self, ui: &mut egui::Ui) {
        let has_printer = self.app.selected_printer().is_some();
        if ui
            .add_enabled(
                self.device_ready() && self.text_edits.is_empty(),
                egui::Button::new("Send now (lasts until the next job)"),
            )
            .on_hover_text(
                "Sends the profile's mode settings, currently the paper width, to the printer now. \
                 Every print job starts with ESC @ and the Windows queue settings, so this lasts \
                 until the next job.",
            )
            .clicked()
        {
            let settings = self.app.settings.clone();
            self.start_device_op("Apply settings", DeviceOp::Apply(settings));
        }
        if ui
            .add_enabled(has_printer, egui::Button::new("Load"))
            .on_hover_text("Reload the saved settings and the Windows printer settings")
            .clicked()
        {
            self.reload_settings();
        }
        if ui.button("Defaults").clicked() {
            self.reset_settings();
        }
        if self.app.has_unsaved_changes() {
            ui.label(RichText::new("modified").color(WARNING));
        }
        if self.selected_busy() {
            ui.spinner();
        }
        if self.save_button(
            ui,
            has_printer && self.text_edits.is_empty(),
            "Save",
            "Save these settings for the selected printer",
        ) {
            self.save_settings();
        }
    }

    /// The INI file row: export and import of the saved settings.
    fn ini_buttons(&mut self, ui: &mut egui::Ui) {
        ui.label("INI file");
        ui.text_edit_singleline(&mut self.ini_path);
        ui.checkbox(&mut self.export_secrets, "Export secrets")
            .on_hover_text("Include the Wi-Fi key in the exported file (stored in plain text)");
        if ui.add_enabled(self.text_edits.is_empty(), egui::Button::new("Export")).clicked() {
            self.export_ini();
        }
        if ui.button("Import").clicked() {
            self.import_ini();
        }
        if !self.text_edits.is_empty() {
            ui.colored_label(ERROR, "Correct the fields with errors before sending or saving.");
        }
    }

    /// The settings of the section shown, in the scrolling area.
    fn settings_fields(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width().min(CONTENT_MAX);
        let stacked = width < STACK_BELOW;
        let left = if stacked {
            width
        } else {
            // The controls keep CONTROL_RIGHT_MARGIN from the edge also when their column is at its minimum.
            (width - CONTROL_MIN - COLUMN_GAP - CONTROL_RIGHT_MARGIN).clamp(240.0, HELP_MAX)
        };
        // The controls keep the normal right margin because without it the
        // drop-downs reached the window edge at a window width of 1031.
        let right = if stacked {
            width
        } else {
            (width - left - COLUMN_GAP - CONTROL_RIGHT_MARGIN).max(CONTROL_MIN)
        };
        self.settings_columns = Some((left, stacked));
        self.settings_rows.clear();
        if self.settings_section == Section::Logo {
            ui.group(|ui| {
                ui.set_max_width(ui.available_width().min(width));
                self.stored_logos_ui(ui);
            });
        }
        // The Windows queue settings tab shows the settings stored only in
        // the Windows queue.
        let part = self.settings_part;
        // For printers known to support Wi-Fi, the Network tab has a switch
        // that changes only which settings appear, Ethernet or Wi-Fi. On
        // printers without Wi-Fi, such as the RP332, the tab shows only
        // Ethernet settings and has no switch.
        let wifi_switch = part == Part::Network && self.wifi_capable();
        if wifi_switch {
            ui.horizontal(|ui| {
                ui.label("Interface:");
                ui.selectable_value(&mut self.network_wifi, false, "Ethernet");
                ui.selectable_value(&mut self.network_wifi, true, "Wi-Fi");
            });
            ui.add_space(8.0);
        }
        let show_wifi = wifi_switch && self.network_wifi;
        if show_wifi {
            let wifi_defs: Vec<&'static SettingDef> = defs_in(self.settings_section)
                .filter(|d| !d.in_queue() && WIFI_IDS.contains(&d.id))
                .collect();
            egui::CollapsingHeader::new("Wi-Fi settings")
                .default_open(true)
                .show(ui, |ui| {
                    for def in wifi_defs {
                        self.setting_row(ui, def, left, right, stacked);
                    }
                });
        } else {
            let defs: Vec<&'static SettingDef> = defs_in(self.settings_section)
                .filter(|d| !d.in_queue() && part.shows(d.id))
                .collect();
            for def in defs {
                self.setting_row(ui, def, left, right, stacked);
            }
        }
        // Configuration group text also wraps at the help column width so that
        // long text, such as the text for Rongta print width mode, does not run
        // on a single line. The Apply groups belong to Ethernet and are hidden
        // in the Wi-Fi view.
        if !show_wifi {
            ui.scope(|ui| {
                ui.set_max_width(left);
                self.config_groups(ui);
            });
        }
        if self.settings_section == Section::Logo {
            ui.separator();
            let slot = self.app.settings.get_u32("logo_slot");
            if ui
                .add_enabled(
                    self.device_ready() && slot > 0,
                    egui::Button::new("Print stored logo"),
                )
                .on_hover_text("Prints the logo slot above (FS p n 0), then feeds and cuts")
                .clicked()
            {
                self.start_device_op("Print stored logo", DeviceOp::PrintStoredLogo(slot));
            }
        }
    }

    /// Apply buttons for the Rongta configuration groups of this section.
    /// Nothing is sent without a second, confirming click.
    fn config_groups(&mut self, ui: &mut egui::Ui) {
        for group in rongta_settings::ConfigGroup::ALL {
            let here = group_on_tab(group, self.settings_section, self.settings_part);
            if !here {
                continue;
            }
            let valid = self.group_valid(group);
            if !valid && self.pending_group == Some(group) {
                self.pending_group = None;
            }
            ui.separator();
            // Each Rongta Apply section starts collapsed to a one-line header
            // with an arrow so the bar stays close to the settings on short
            // tabs. egui remembers the open state for the session.
            egui::CollapsingHeader::new(
                RichText::new(format!("Rongta {}", group.label())).strong(),
            )
            .id_salt(("rongta_group", group.label()))
            .default_open(false)
            .show(ui, |ui| {
                    let source = match group.confirmed() {
                        Some(confirmed) => format!(
                            "Sent only when you press Apply. The bytes are the ones Rongta's PrinterTool \
                             sends. {confirmed} Not tested: whether the value stays after the printer is \
                             switched off."
                        ),
                        None => "Sent only when you press Apply. The bytes are the ones Rongta's \
                                 PrinterTool sends, not yet confirmed on the RP332."
                            .to_string(),
                    };
                    ui.label(
                        RichText::new(format!(
                            "{source} The printer cannot report these values back, so note the old \
                             values (self-test page) first."
                        ))
                        .small()
                        .weak(),
                    );
                    warning_ui(ui, "Warning", group.warning());
                    if !valid {
                        error_ui(ui, "Correct the field with the error first.");
                        ui.add_enabled(false, egui::Button::new(format!("Apply {}", group.label())));
                        return;
                    }
                    match self.app.settings.group_frames(group) {
                        Err(e) => {
                            error_ui(ui, &e.to_string());
                        }
                        Ok(frames) => {
                            for f in &frames {
                                ui.label(RichText::new(rongta_app::format_hex(f)).monospace().small());
                            }
                            ui.horizontal(|ui| {
                                if self.pending_group == Some(group) {
                                    ui.label(format!("Send the {} to the selected printer?", group.label()));
                                    if ui
                                        .add_enabled(self.device_ready(), egui::Button::new("Confirm"))
                                        .clicked()
                                    {
                                        self.pending_group = None;
                                        let settings = self.app.settings.clone();
                                        self.start_device_op(
                                            &format!("Apply {}", group.label()),
                                            DeviceOp::ApplyGroup(settings, group),
                                        );
                                    }
                                    if ui.button("Cancel").clicked() {
                                        self.pending_group = None;
                                    }
                                } else if ui
                                    .add_enabled(
                                        self.device_ready(),
                                        egui::Button::new(format!("Apply {}", group.label())),
                                    )
                                    .clicked()
                                {
                                    self.pending_group = Some(group);
                                }
                                if group == rongta_settings::ConfigGroup::Alarms
                                    && ui
                                        .add_enabled(self.device_ready(), egui::Button::new("Query cutter count"))
                                        .on_hover_text("Sends 1F 1B 1F 19 00 02 and logs the raw answer")
                                        .clicked()
                                {
                                    self.start_device_op("Query cutter count", DeviceOp::QueryCounter);
                                }
                            });
                        }
                    }
            });
        }
    }

    fn export_ini(&mut self) {
        if !self.text_edits.is_empty() {
            self.report_error("Correct the highlighted fields before exporting.");
            return;
        }
        let path = self.ini_path.clone();
        let text = if self.export_secrets {
            self.app.settings.to_ini()
        } else {
            self.app.settings.to_ini_without_secrets()
        };
        match std::fs::write(&path, text) {
            Ok(()) => self.report_success(format!("Wrote {path}")),
            Err(e) => self.report_error(format!("Cannot write {path}: {e}")),
        }
    }

    fn import_ini(&mut self) {
        let path = self.ini_path.clone();
        match std::fs::read_to_string(&path)
            .map_err(|e| format!("Cannot read {path}: {e}"))
            .and_then(|text| PrinterSettings::from_ini_with_notes(&text))
        {
            Ok((settings, notes)) => {
                self.app.settings = settings;
                self.app.dirty = true;
                self.clear_setting_edits();
                let count = notes.len();
                for note in notes {
                    self.app.log.push(LogEntry::info(note));
                }
                let mut message = format!("Wrongta imported {path} without saving the changes.");
                if count > 0 {
                    let noun = if count == 1 { "setting" } else { "settings" };
                    message.push_str(&format!(
                        " The import skipped {count} {noun} managed by the Windows queue."
                    ));
                }
                self.report_success(message);
            }
            Err(e) => self.report_error(format!("Import failed: {e}")),
        }
    }

    fn setting_widget(&mut self, ui: &mut egui::Ui, def: &SettingDef) {
        let current = self
            .app
            .settings
            .get(def.id)
            .cloned()
            .unwrap_or(SettingValue::Number(0));
        let mut changed: Option<SettingValue> = None;
        match def.kind {
            Kind::Toggle => {
                let mut on = current.as_bool();
                let label = if on { "On" } else { "Off" };
                if ui.checkbox(&mut on, label).changed() {
                    changed = Some(SettingValue::Bool(on));
                }
            }
            Kind::Enum(choices) => {
                let first = choices.first().map(|c| c.value).unwrap_or(0);
                let mut value = current.as_u32().unwrap_or(first);
                let selected = choices
                    .iter()
                    .find(|c| c.value == value)
                    .map(|c| c.label)
                    .unwrap_or("?");
                egui::ComboBox::from_id_salt(def.id)
                    .selected_text(selected)
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for choice in choices {
                            ui.selectable_value(&mut value, choice.value, choice.label);
                        }
                    });
                if Some(value) != current.as_u32() {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Number {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_u32().unwrap_or(min);
                let old = value;
                if max.saturating_sub(min) > 255 {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::DragValue::new(&mut value)
                                .range(min..=max)
                                .speed(step.max(1) as f64),
                        );
                        if !unit.is_empty() {
                            ui.label(unit);
                        }
                    });
                } else {
                    ui.add(
                        egui::Slider::new(&mut value, min..=max)
                            .step_by(step.max(1) as f64)
                            .suffix(format!(" {unit}")),
                    );
                }
                if value != old {
                    changed = Some(SettingValue::Number(value));
                }
            }
            Kind::Signed {
                min,
                max,
                step,
                unit,
            } => {
                let mut value = current.as_i32().unwrap_or(0);
                let old = value;
                ui.add(
                    egui::Slider::new(&mut value, min..=max)
                        .step_by(step.max(1) as f64)
                        .suffix(format!(" {unit}")),
                );
                if value != old {
                    changed = Some(SettingValue::Signed(value));
                }
            }
            Kind::Text { secret, .. } => {
                // Show the text being typed even while it does not validate
                // yet (e.g. a half-typed IP address); the setting keeps its
                // last valid value until then.
                let mut text = match self.text_edits.get(def.id) {
                    Some((text, _)) => text.clone(),
                    None => current.as_str().unwrap_or("").to_string(),
                };
                ui.vertical(|ui| {
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut text)
                            .password(secret)
                            .desired_width(280.0),
                    );
                    if response.changed() {
                        match self.edit_setting(def.id, SettingValue::Text(text.clone())) {
                            Ok(()) => {
                                self.text_edits.remove(def.id);
                            }
                            Err(e) => {
                                self.text_edits.insert(def.id, (text, e));
                            }
                        }
                    }
                    if let Some((_, error)) = self.text_edits.get(def.id) {
                        error_ui(ui, error);
                    }
                    if secret {
                        ui.label(
                            RichText::new(
                                "Not stored in the Windows printer settings; apply it to the \
                                 printer from here.",
                            )
                            .small()
                            .weak(),
                        );
                    }
                });
            }
        }
        if let Some(value) = changed {
            if let Err(e) = self.edit_setting(def.id, value) {
                self.report_error(format!("{}: {e}", def.label));
            }
        }
    }

    // -- Windows queue settings -----------------------------------------

    /// Read the queue of the printer selected on the left (by its USB
    /// port, from a fresh list of the Rongta queues) and its settings.
    fn queue_refresh(&mut self) {
        let Some(printer) = self.app.selected_printer().cloned() else {
            if self.queue_panel.edits.is_empty() {
                self.queue_panel.queue = Some(Ok(None));
                self.queue_panel.view = None;
                self.queue_panel.others.clear();
            }
            return;
        };
        if self.demo {
            self.queue_panel.queue = Some(Err("Demo mode: no Windows print queues.".into()));
            return;
        }
        let result = self
            .jobs
            .start(JobKey::Queue, "Reading the queue settings", move || {
                let infos = list_rongta_queue_infos();
                let queues = infos.as_ref().ok().cloned();
                let (queue, others) = match &infos {
                    Ok(infos) => {
                        let (first, others) = queue_of_printer(infos, &printer);
                        (Ok(first), others)
                    }
                    Err(e) => (Err(e.clone()), Vec::new()),
                };
                let view = match &queue {
                    Ok(Some(name)) => Some(read_queue_view(name)),
                    _ => None,
                };
                JobOutput::Queue(QueueOutcome {
                    port: printer.port_name.clone(),
                    queue: Some(queue),
                    others,
                    queues,
                    saved: None,
                    view,
                    message: None,
                    written: Vec::new(),
                })
            });
        if let Err(e) = result {
            self.toast(e, false);
        }
    }

    /// Write the pending changes, for this user or (as administrator) for
    /// every user, then read the queue back.
    fn queue_save(&mut self) {
        let every_user = self.queue_panel.every_user;
        let Some(Ok(view)) = &self.queue_panel.view else {
            return;
        };
        let queue = view.queue.clone();
        let edits = self.queue_panel.edits.clone();
        if edits.is_empty() {
            return;
        }
        // The queue shown is always the selected printer's.
        let Some(port) = self.app.selected_printer().map(|p| p.port_name.clone()) else {
            return;
        };
        if !every_user && self.queue_panel.has_property_edits() {
            self.report_error(
                "Cash drawer and panel buttons belong to the queue for every user: use Save for \
                 every user",
            );
            return;
        }
        let result = self
            .jobs
            .start(JobKey::Queue, "Saving the queue settings", move || {
                let written = if every_user {
                    write_queue_for_everyone(&queue, &edits)
                } else {
                    write_queue_for_me(&queue, &edits)
                };
                let view = read_queue_view(&queue);
                let message = match (&written, &view) {
                    (Err(e), _) => (format!("Saving the settings of {queue} failed: {e}"), false),
                    (Ok(()), Err(e)) => (format!("Saved, but reading {queue} back failed: {e}"), false),
                    (Ok(()), Ok(v)) => {
                        let missing = not_taken_in(v, &edits, every_user);
                        if missing.is_empty() {
                            let whom = if every_user {
                                "every user (read back from the queue's default)"
                            } else {
                                "you (read back from your own settings)"
                            };
                            (format!("Saved the settings of {queue} for {whom}"), true)
                        } else {
                            (
                                format!("Some settings of {queue} did not take: {}", missing.join("; ")),
                                false,
                            )
                        }
                    }
                };
                JobOutput::Queue(QueueOutcome {
                    port,
                    queue: None,
                    others: Vec::new(),
                    queues: None,
                    saved: Some(queue),
                    view: Some(view),
                    message: Some(message),
                    written: if written.is_ok() { edits } else { Vec::new() },
                })
            });
        if let Err(e) = result {
            self.toast(e, false);
        }
    }

    fn finish_queue_job(&mut self, outcome: QueueOutcome) {
        if let Some(queues) = outcome.queues {
            self.windows_queues = Ok(queues);
        }
        let selected = self.app.selected_printer().is_some_and(|p| p.port_name == outcome.port);
        let same_queue = matches!(
            (&outcome.saved, &self.queue_panel.queue),
            (Some(saved), Some(Ok(Some(shown)))) if saved == shown
        );
        let disconnected = self.queue_panel.missing_port.as_ref() == Some(&outcome.port);
        if same_queue && (selected || disconnected) {
            self.queue_panel.edits.retain(|edit| !outcome.written.contains(edit));
        }
        if !selected || (outcome.saved.is_some() && !same_queue) {
            if disconnected && same_queue {
                if let Some(view) = outcome.view {
                    self.queue_panel.view = Some(view);
                }
            }
            if let Some((message, ok)) = outcome.message {
                if ok {
                    self.report_success(message);
                } else {
                    self.report_error(message);
                }
            }
            return;
        }
        if let Some(queue) = outcome.queue {
            if !matches!(queue, Ok(Some(_))) {
                self.queue_panel.view = None;
            }
            self.queue_panel.queue = Some(queue);
            self.queue_panel.others = outcome.others;
        }
        if let Some(view) = outcome.view {
            self.queue_panel.view = Some(view);
        }
        if let Some((message, ok)) = outcome.message {
            // Shown once, in the status line under the tab's buttons (it
            // stays until the next save), and kept in the Activity log. No
            // toast or banner repeats it.
            self.app.log.push(if ok {
                LogEntry::success(message.clone())
            } else {
                LogEntry::error(message.clone())
            });
            self.queue_panel.status = Some((message, ok));
        }
    }

    fn open_queue_properties(&mut self, queue: &str) {
        #[cfg(windows)]
        let result = open_printer_properties(queue);
        #[cfg(not(windows))]
        let result: Result<(), String> =
            Err(format!("the printer properties of {queue} exist only on Windows"));
        if let Err(e) = result {
            self.report_error(e);
        }
    }

    /// The selected printer's queue's own settings: the 9 print ticket
    /// settings and the 2 printer properties.
    /// The Windows queue settings tab above its button bar. Returns the
    /// scope shown and the queue when the bar applies.
    fn queue_panel_body(&mut self, ui: &mut egui::Ui) -> Option<(bool, String)> {
        let busy = self.jobs.is_running(&JobKey::Queue);
        if self.queue_panel.queue.is_none() && !busy && !self.measuring {
            self.queue_refresh();
        }
        ui.label(
            RichText::new(
                "Windows keeps these settings with the print queue and uses them for every job. \
                 They are not part of the saved settings. This tab always shows the queue of the \
                 printer selected in the list on the left.",
            )
            .small()
            .weak(),
        );
        // The selection on the left determines the printer, so this tab
        // needs no separate queue selector.
        let Some(printer) = self.app.selected_printer().cloned() else {
            ui.label(
                "No printer is selected. Select a printer in the list on the left to see the \
                 settings of its Windows print queue.",
            );
            return None;
        };
        let printer_name = self.printer_name(&printer);
        let queue = match &self.queue_panel.queue {
            None => {
                ui.spinner();
                return None;
            }
            Some(Err(e)) => {
                error_ui(ui, &format!("Cannot read the Windows print queues: {e}"));
                if !self.demo && ui.add_enabled(!busy, egui::Button::new("Retry")).clicked() {
                    self.queue_refresh();
                }
                return None;
            }
            Some(Ok(None)) => {
                ui.label(format!(
                    "The selected printer ({printer_name}) has no Windows print queue, so it has \
                     no Windows queue settings. Add a queue for it in the Windows printers tab."
                ));
                if ui.add_enabled(!busy, egui::Button::new("Reload")).clicked() {
                    self.queue_refresh();
                }
                return None;
            }
            Some(Ok(Some(name))) => name.clone(),
        };
        let mut reload = false;
        ui.horizontal(|ui| {
            ui.label("Queue of the selected printer:");
            ui.label(RichText::new(queue.as_str()).strong());
            reload = ui.add_enabled(!busy, egui::Button::new("Reload")).clicked();
            if busy {
                ui.spinner();
            }
        });
        if !self.queue_panel.others.is_empty() {
            ui.label(
                RichText::new(format!(
                    "This printer also has the Windows queue {}. This tab shows {queue}.",
                    self.queue_panel.others.join(", ")
                ))
                .small()
                .weak(),
            );
        }
        if reload {
            self.queue_panel.edits.clear();
            self.queue_refresh();
            return None;
        }
        let view = match &self.queue_panel.view {
            None => return None,
            Some(Err(e)) => {
                error_ui(ui, &format!("Cannot read the settings: {e}"));
                return None;
            }
            Some(Ok(v)) => v.clone(),
        };
        if view.queue != queue {
            return None;
        }
        let mut every_user = self.queue_panel.every_user;
        ui.horizontal_wrapped(|ui| {
            ui.label("Show and edit");
            ui.add_enabled_ui(!busy, |ui| {
                ui.radio_value(&mut every_user, false, "Your own settings");
                ui.radio_value(&mut every_user, true, "Default for every user");
            });
        });
        if every_user != self.queue_panel.every_user {
            // Edits are against the values of one scope: switching drops them.
            self.queue_panel.every_user = every_user;
            self.queue_panel.edits.clear();
        }
        let ticket = match view.ticket_for(every_user) {
            Ok(t) => t.clone(),
            Err(e) => {
                error_ui(ui, &format!("Cannot read the queue's default for every user: {e}"));
                self.queue_status_ui(ui);
                return None;
            }
        };
        let source = match (every_user, ticket.level) {
            (false, 9) => "Document settings: your own settings for this queue (they win over the default).",
            (false, _) => {
                "Document settings: you have none of your own, so these are the queue's default."
            }
            (true, 8) => "Document settings: the queue's default for every user.",
            (true, _) => {
                "Document settings: the queue's default for every user (Windows stores no \
                 separate default, these are the queue's settings)."
            }
        };
        ui.label(RichText::new(source).small().weak());
        if every_user && view.ticket.level == 9 {
            ui.label(
                RichText::new(
                    "You have settings of your own for this queue: your jobs use those, not this \
                     default.",
                )
                .small()
                .weak(),
            );
        }
        egui::Grid::new("queue_ticket")
            .num_columns(2)
            .spacing([24.0, 6.0])
            .show(ui, |ui| {
                for feature in &ticket.features {
                    let current = ticket.selected(feature.id).map(str::to_string);
                    let shown = self
                        .queue_panel
                        .edit(feature.id)
                        .map(str::to_string)
                        .or_else(|| current.clone())
                        .unwrap_or_default();
                    let mut value = shown.clone();
                    ui.label(feature.label.as_str()).on_hover_text(feature.id);
                    ui.add_enabled_ui(!busy, |ui| {
                        egui::ComboBox::from_id_salt(("queue_ticket", feature.id))
                            .selected_text(feature.option_label(&value))
                            .width(280.0)
                            .show_ui(ui, |ui| {
                                for o in &feature.options {
                                    ui.selectable_value(&mut value, o.name.clone(), o.label.as_str());
                                }
                            });
                    });
                    if value != shown {
                        self.queue_panel.set_edit(feature.id, value, current.as_deref());
                    }
                    ui.end_row();
                }
            });
        ui.label(
            RichText::new(if every_user {
                "Printer properties: the queue's, for every user (administrator)."
            } else {
                "Printer properties: the queue's, for every user. Choose Default for every user \
                 to change them."
            })
            .small()
            .weak(),
        );
        match &view.props {
            Err(e) => {
                error_ui(ui, &format!("Cannot read the cash drawer and panel buttons: {e}"));
            }
            Ok(props) => {
                egui::Grid::new("queue_props")
                    .num_columns(2)
                    .spacing([24.0, 6.0])
                    .show(ui, |ui| {
                        for def in rongta_app::printer_props::defs() {
                            let Some(current) = props.value(def.id).map(str::to_string) else {
                                continue;
                            };
                            let shown = self
                                .queue_panel
                                .edit(def.id)
                                .map(str::to_string)
                                .unwrap_or_else(|| current.clone());
                            let mut value = shown.clone();
                            ui.label(def.label).on_hover_text(def.id);
                            ui.add_enabled_ui(every_user && !busy, |ui| {
                                egui::ComboBox::from_id_salt(("queue_prop", def.id))
                                    .selected_text(rongta_app::printer_props::value_label(&value))
                                    .show_ui(ui, |ui| {
                                        for v in rongta_app::printer_props::VALUES {
                                            ui.selectable_value(
                                                &mut value,
                                                v.to_string(),
                                                rongta_app::printer_props::value_label(v),
                                            );
                                        }
                                    });
                            });
                            if value != shown {
                                self.queue_panel.set_edit(def.id, value, Some(current.as_str()));
                            }
                            ui.end_row();
                        }
                    });
            }
        }
        Some((every_user, view.queue.clone()))
    }

    /// The Windows queue settings tab's button bar, under its settings area.
    fn queue_bar_ui(&mut self, ui: &mut egui::Ui, every_user: bool, queue: &str) {
        let busy = self.jobs.is_running(&JobKey::Queue);
        let edited = !self.queue_panel.edits.is_empty();
        let props_edited = self.queue_panel.has_property_edits();
        ui.horizontal_wrapped(|ui| {
            let (label, hint) = if every_user {
                (
                    "Save for every user (administrator)",
                    "The queue's default and its printer properties, through wrongta-tool started \
                     as administrator, then read back from the queue's default",
                )
            } else {
                (
                    "Save for me",
                    "Your own settings for this queue (no administrator rights needed)",
                )
            };
            if ui.add_enabled(edited, egui::Button::new("Discard changes")).clicked() {
                self.queue_panel.edits.clear();
            }
            if ui.button("Windows printer properties").clicked() {
                self.open_queue_properties(queue);
            }
            if edited {
                ui.label(RichText::new("modified").color(WARNING));
            }
            let enabled = edited && !busy && (every_user || !props_edited);
            if self.save_button(ui, enabled, label, hint) {
                self.queue_save();
            }
        });
        if props_edited && !every_user {
            ui.label(
                RichText::new("Cash drawer and panel buttons can only be saved for every user.")
                    .small()
                    .weak(),
            );
        }
        self.queue_status_ui(ui);
    }

    /// The outcome of the last save, until the next one.
    fn queue_status_ui(&self, ui: &mut egui::Ui) {
        if let Some((message, ok)) = &self.queue_panel.status {
            let color = if *ok { SUCCESS } else { ERROR };
            ui.colored_label(color, message.as_str());
        }
    }

    // -- Tools ----------------------------------------------------------

    fn tools_page(&mut self, ui: &mut egui::Ui) {
        let ready = self.device_ready();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("Tools");
                if self.selected_busy() {
                    ui.spinner();
                }
            });
            ui.add_space(6.0);

            ui.group(|ui| {
                ui.label(RichText::new("Test page").strong());
                ui.horizontal(|ui| {
                    ui.label("Title");
                    ui.text_edit_singleline(&mut self.app.test_page.title);
                });
                ui.horizontal(|ui| {
                    ui.label("Subtitle");
                    ui.text_edit_singleline(&mut self.app.test_page.subtitle);
                });
                ui.horizontal(|ui| {
                    ui.label("Body");
                    ui.text_edit_multiline(&mut self.app.test_page.body);
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.app.test_page.bold, "Bold");
                    ui.checkbox(&mut self.app.test_page.align_center, "Centered");
                    ui.checkbox(&mut self.app.test_page.cut, "Cut");
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.feed)
                            .range(0..=10)
                            .prefix("feed "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.width)
                            .range(1..=8)
                            .prefix("w "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.app.test_page.height)
                            .range(1..=8)
                            .prefix("h "),
                    );
                });
                if ui
                    .add_enabled(ready, egui::Button::new("Print test page"))
                    .clicked()
                {
                    let page = self.app.test_page.clone();
                    self.start_device_op("Test page", DeviceOp::PrintTest(page));
                }
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Text and formatting").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("align")
                        .selected_text(["Left", "Center", "Right"][self.tools.align.min(2)])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["Left", "Center", "Right"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.align, i, *name);
                            }
                        });
                    ui.checkbox(&mut self.tools.bold, "Bold");
                    ui.checkbox(&mut self.tools.inverse, "Inverse");
                    ui.add(egui::Slider::new(&mut self.tools.width, 1..=8).text("width"));
                    ui.add(egui::Slider::new(&mut self.tools.height, 1..=8).text("height"));
                    ui.add(egui::Slider::new(&mut self.tools.underline, 0..=2).text("underline"));
                });
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.text);
                    if ui.add_enabled(ready, egui::Button::new("Print")).clicked() {
                        let data = self.text_escpos();
                        self.start_device_op("Print text", DeviceOp::Write(data));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Barcode").strong());
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("barcode_kind")
                        .selected_text(BARCODE_KINDS[self.tools.barcode_kind.min(8)].0)
                        .show_ui(ui, |ui| {
                            for (i, (name, _)) in BARCODE_KINDS.iter().enumerate() {
                                ui.selectable_value(&mut self.tools.barcode_kind, i, *name);
                            }
                        });
                    ui.text_edit_singleline(&mut self.tools.barcode_data);
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_height)
                            .range(1..=255)
                            .prefix("h "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut self.tools.barcode_width)
                            .range(1..=6)
                            .prefix("w "),
                    );
                    if ui
                        .add_enabled(ready, egui::Button::new("Print barcode"))
                        .clicked()
                    {
                        match self.barcode_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print barcode", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("Barcode: {e}")),
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("QR code").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.qr_data);
                    ui.add(egui::Slider::new(&mut self.tools.qr_module, 1..=16).text("module"));
                    egui::ComboBox::from_id_salt("qr_ec")
                        .selected_text(["L", "M", "Q", "H"][self.tools.qr_ec.min(3)])
                        .show_ui(ui, |ui| {
                            for (i, name) in ["L", "M", "Q", "H"].iter().enumerate() {
                                ui.selectable_value(&mut self.tools.qr_ec, i, *name);
                            }
                        });
                    if ui
                        .add_enabled(ready, egui::Button::new("Print QR"))
                        .clicked()
                    {
                        match self.qr_escpos() {
                            Ok(data) => {
                                self.start_device_op("Print QR code", DeviceOp::Write(data))
                            }
                            Err(e) => self.report_error(format!("QR code: {e}")),
                        }
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Feed and cut").strong());
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut self.tools.feed, 0..=10).text("feed"));
                    ui.checkbox(&mut self.tools.cut_full, "Full cut");
                    if ui
                        .add_enabled(ready, egui::Button::new("Feed + cut"))
                        .clicked()
                    {
                        let mode = if self.tools.cut_full {
                            CutMode::Full
                        } else {
                            CutMode::Partial
                        };
                        let feed = self.tools.feed;
                        self.start_device_op("Feed + cut", DeviceOp::FeedCut { feed, mode });
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Raw data").strong());
                ui.horizontal(|ui| {
                    ui.text_edit_singleline(&mut self.tools.hex);
                    if ui
                        .add_enabled(ready, egui::Button::new("Send hex"))
                        .clicked()
                    {
                        let hex = self.tools.hex.clone();
                        self.start_device_op("Send hex", DeviceOp::SendHex(hex));
                    }
                    if ui
                        .add_enabled(ready, egui::Button::new("Send text"))
                        .clicked()
                    {
                        let text = self.tools.text.clone().into_bytes();
                        self.start_device_op("Send text", DeviceOp::Write(text));
                    }
                });
            });

            ui.add_space(8.0);
            ui.group(|ui| {
                ui.label(RichText::new("Logo").strong());
                ui.horizontal(|ui| {
                    ui.label("Image file");
                    ui.text_edit_singleline(&mut self.tools.logo_path);
                    if ui
                        .add_enabled(ready, egui::Button::new("Print logo"))
                        .clicked()
                    {
                        let path = self.tools.logo_path.clone();
                        if path.trim().is_empty() {
                            self.toast("Choose an image file first", false);
                        } else {
                            let paper_width_mm = self.app.settings.get_u32("paper_width");
                            self.start_device_op(
                                "Print logo",
                                DeviceOp::Logo {
                                    path,
                                    paper_width_mm,
                                },
                            );
                        }
                    }
                });
                ui.label(
                    RichText::new(format!(
                        "Transparent areas print white. Images are scaled to the paper width; \
                         at most {} dots tall.",
                        logo::MAX_LOGO_ROWS
                    ))
                    .small()
                    .weak(),
                );
            });
        });
    }

    fn text_escpos(&self) -> Vec<u8> {
        let mut esc = EscPos::new();
        esc.init()
            .align(match self.tools.align {
                1 => rongta_escpos::Align::Center,
                2 => rongta_escpos::Align::Right,
                _ => rongta_escpos::Align::Left,
            })
            .bold(self.tools.bold)
            .inverse(self.tools.inverse)
            .underline(self.tools.underline)
            .size(self.tools.width, self.tools.height)
            .line(&self.tools.text)
            .feed(2);
        esc.into_bytes()
    }

    fn barcode_escpos(&self) -> Result<Vec<u8>, String> {
        let kind = BARCODE_KINDS[self.tools.barcode_kind.min(BARCODE_KINDS.len() - 1)].1;
        let mut esc = EscPos::new();
        esc.init();
        esc.barcode(
            kind,
            self.tools.barcode_data.as_bytes(),
            self.tools.barcode_height,
            self.tools.barcode_width,
        )
        .map_err(|e| e.to_string())?
        .feed(2);
        Ok(esc.into_bytes())
    }

    fn qr_escpos(&self) -> Result<Vec<u8>, String> {
        let ec = match self.tools.qr_ec {
            0 => QrErrorCorrection::Low,
            1 => QrErrorCorrection::Medium,
            2 => QrErrorCorrection::Quartile,
            _ => QrErrorCorrection::High,
        };
        let mut esc = EscPos::new();
        esc.init();
        esc.qr(self.tools.qr_data.as_bytes(), self.tools.qr_module, ec)
            .map_err(|e| e.to_string())?
            .feed(2);
        Ok(esc.into_bytes())
    }

    // -- Status ---------------------------------------------------------

    fn status_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Status");
        ui.horizontal(|ui| {
            if ui
                .add_enabled(self.device_ready(), egui::Button::new("Query status"))
                .clicked()
            {
                self.start_device_op("Query status", DeviceOp::QueryStatus);
            }
            if self.selected_busy() {
                ui.spinner();
            }
        });
        ui.separator();
        match self.app.status {
            Some(report) => status_grid(ui, &report),
            None if self.app.status_raw.is_some() => {
                error_ui(ui, "The last status query failed: the printer state is unknown.");
            }
            None => {
                ui.label("No status queried yet.");
            }
        }
        if let Some(raw) = self.app.status_raw {
            ui.add_space(6.0);
            ui.label(RichText::new("Raw answers (DLE EOT 1..4)").strong());
            let text = raw
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    format!(
                        "{}: {}",
                        i + 1,
                        b.map(|v| format!("{v:02X}")).unwrap_or_else(|| "--".into())
                    )
                })
                .collect::<Vec<_>>()
                .join("   ");
            ui.label(RichText::new(text).monospace());
        }
    }

    // -- Windows integration --------------------------------------------

    fn windows_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Windows printers");
        ui.label(
            "Install the UniDrv driver and create one queue per connected printer on its \
             Windows USB port. You can adjust queue settings in Windows printer properties.",
        );
        ui.separator();
        ui.label(RichText::new("Driver variants").strong());
        egui::Grid::new("driver_variants")
            .num_columns(4)
            .spacing([18.0, 2.0])
            .show(ui, |ui| {
                for variant in rongta_driver::DRIVER_VARIANTS {
                    ui.label(variant.name);
                    ui.label(format!("{} mm", variant.paper_width_mm));
                    ui.label(format!("{} dpi", variant.dpi));
                    ui.label(format!("{} dots", variant.max_dots));
                    ui.end_row();
                }
            });
        ui.label(format!(
            "{} setting(s) of this printer are exposed in the Windows property sheets.",
            self.app.settings.gpd_features().len() + self.app.settings.action_gpd_features().len()
        ));
        ui.separator();
        #[cfg(windows)]
        self.windows_controls(ui);
        #[cfg(not(windows))]
        {
            warning_ui(ui, "This page is available in the Windows build only.", "");
            ui.label("The GUI and the settings pages work on every platform; driver and queue installation needs Windows.");
        }
    }

    #[cfg(windows)]
    fn windows_controls(&mut self, ui: &mut egui::Ui) {
        let busy = self.jobs.is_running(&JobKey::Windows);
        if self.monitor_state.is_none() && !busy {
            self.check_monitor();
        }
        let busy = self.jobs.is_running(&JobKey::Windows);
        ui.horizontal(|ui| {
            ui.label("Port monitor:");
            match &self.monitor_state {
                None => {
                    ui.label(RichText::new("checking...").weak());
                }
                // Queues print through Windows' own USB port monitor
                // (USB001, ...). Only an old wrongta monitor still
                // registered is worth a note.
                Some(Ok(false)) => {
                    ui.colored_label(SUCCESS, "No port monitor needed (Windows USB port)");
                }
                Some(Ok(true)) => {
                    warning_ui(
                        ui,
                        "an old wrongta port monitor is still registered",
                        "wrongta-tool monitor uninstall removes it",
                    );
                }
                Some(Err(e)) => {
                    warning_ui(ui, "unknown", &e.to_string());
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("Check")).clicked() {
                self.check_monitor();
            }
            if busy {
                ui.spinner();
            }
        });
        let install_dir = rongta_driver::install::install_dir();
        let source_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.to_path_buf()));
        ui.label(
            RichText::new(format!(
                "The driver and the queues are installed from the Rongta program folder ({}). The \
                 program files are first copied there from the folder of this program ({}); only \
                 run the installation from a folder that only administrators can change.",
                install_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|e| e.clone()),
                source_dir
                    .as_ref()
                    .map(|d| d.display().to_string())
                    .unwrap_or_else(|| "unknown".into()),
            ))
            .small()
            .weak(),
        );
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, egui::Button::new("Install driver + create queues"))
                .clicked()
            {
                self.install_all();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("List queues"))
                .clicked()
            {
                self.list_queues();
            }
            if ui
                .add_enabled(!busy, egui::Button::new("Remove all Rongta queues"))
                .clicked()
            {
                self.confirm = Some(Confirm::RemoveQueues);
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .show(ui, |ui| {
                ui.label(RichText::new(&self.windows_output).monospace());
            });
    }

    #[cfg(windows)]
    fn start_windows_task(
        &mut self,
        label: &str,
        work: impl FnOnce() -> WindowsOutcome + Send + 'static,
    ) {
        if let Err(e) = self
            .jobs
            .start(JobKey::Windows, label, move || JobOutput::Windows(work()))
        {
            self.toast(e, false);
        }
    }

    /// [`Self::start_windows_task`] for a task that changes Windows.
    #[cfg(windows)]
    fn start_windows_change(
        &mut self,
        label: &str,
        work: impl FnOnce() -> WindowsOutcome + Send + 'static,
    ) {
        if let Err(e) = self
            .jobs
            .start_must_finish(JobKey::Windows, label, move || JobOutput::Windows(work()))
        {
            self.toast(e, false);
        }
    }

    #[cfg(windows)]
    fn check_monitor(&mut self) {
        self.start_windows_task("Checking the port monitor", || WindowsOutcome {
            ok: true,
            quiet: true,
            monitor: Some(monitor_state()),
            ..Default::default()
        });
    }

    #[cfg(windows)]
    fn install_all(&mut self) {
        let printers = self.app.printers.clone();
        self.start_windows_change("Installing Windows printers", move || {
            let report = rongta_driver::install::install_all(&printers);
            let ok = report.ok();
            let message = if ok {
                format!(
                    "Windows printers installed ({} queue(s))",
                    report.queues.len()
                )
            } else {
                "Installation had errors; see the Windows printers page".to_string()
            };
            WindowsOutcome {
                output: Some(report.summary()),
                message,
                ok,
                monitor: Some(monitor_state()),
                registry_changed: true,
                ..Default::default()
            }
        });
    }

    #[cfg(windows)]
    fn list_queues(&mut self) {
        self.start_windows_task(
            "Listing queues",
            || match rongta_driver::install::list_queues() {
                Ok(queues) => WindowsOutcome {
                    output: Some(if queues.is_empty() {
                        "no Rongta queues".into()
                    } else {
                        queues.join("\n")
                    }),
                    ok: true,
                    quiet: true,
                    ..Default::default()
                },
                Err(e) => WindowsOutcome {
                    output: Some(e.clone()),
                    message: format!("Listing queues failed: {e}"),
                    ..Default::default()
                },
            },
        );
    }

    #[cfg(windows)]
    fn remove_queues(&mut self) {
        self.start_windows_change("Removing queues", || {
            Self::removal_outcome(rongta_driver::install::remove_all_queues())
        });
    }

    // A failed removal can still change the list because some queues may be gone.
    #[cfg(any(windows, test))]
    fn removal_outcome(result: Result<Vec<String>, String>) -> WindowsOutcome {
        match result {
            Ok(removed) => WindowsOutcome {
                output: Some(if removed.is_empty() {
                    "no Rongta queues".into()
                } else {
                    format!("removed:\n{}", removed.join("\n"))
                }),
                message: format!("Removed {} queue(s)", removed.len()),
                ok: true,
                registry_changed: true,
                removal_finished: true,
                ..Default::default()
            },
            Err(e) => WindowsOutcome {
                output: Some(e.clone()),
                message: format!("Removing queues failed: {e}"),
                registry_changed: true,
                removal_finished: true,
                ..Default::default()
            },
        }
    }

    #[cfg(not(windows))]
    fn remove_queues(&mut self) {
        self.toast("Queues can only be removed on Windows", false);
    }

    // -- Log ------------------------------------------------------------

    fn log_page(&mut self, ui: &mut egui::Ui) {
        ui.heading("Activity");
        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                self.app.log.clear();
            }
        });
        ui.separator();
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                // Each entry has a short coloured tag followed by the message
                // in the normal text colour.
                for entry in &self.app.log {
                    let (tag, color) = match entry.kind {
                        LogKind::Error => ("error", ERROR),
                        LogKind::Success => ("ok", SUCCESS),
                        LogKind::Sent => ("sent", ACCENT),
                        LogKind::Received => ("received", ACCENT),
                        LogKind::Info => ("info", WEAK_TEXT),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tag).monospace().color(color));
                        ui.label(entry.message.as_str());
                    });
                }
            });
    }
}

impl eframe::App for RongtaGui {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_jobs();
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        // Ending the process now could leave the Print Spooler stopped.
        let message = if let Some(label) = self.jobs.blocks_closing() {
            format!("{label} is still running. Close the window when it has finished.")
        } else if self.logo_drafts.values().any(|draft| draft.writing.is_some()) {
            "Wrongta is still sending logos to the printer. Close the window when the operation has finished.".into()
        } else {
            return;
        };
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        self.toast(message, false);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

#[cfg(windows)]
fn monitor_state() -> Result<bool, String> {
    rongta_driver::install::monitor_registered().map_err(|e| e.to_string())
}

const BARCODE_KINDS: [(&str, BarcodeKind); 9] = [
    ("UPC-A", BarcodeKind::UpcA),
    ("UPC-E", BarcodeKind::UpcE),
    ("EAN13", BarcodeKind::Ean13),
    ("EAN8", BarcodeKind::Ean8),
    ("Code39", BarcodeKind::Code39),
    ("ITF", BarcodeKind::Itf),
    ("Codabar", BarcodeKind::Codabar),
    ("Code93", BarcodeKind::Code93),
    ("Code128", BarcodeKind::Code128),
];

/// List entry for a printer: the names of its Windows print queues as
/// Windows has them now (`queues`, found by port), the Windows USB port and
/// the serial number behind it, then the model. Printers that share a serial
/// number with another device are flagged.
/// The name, port, serial and model use the normal text colour. A duplicate
/// serial number adds one short amber warning line.
fn printer_label(style: &egui::Style, printer: &UsbPrinter, queues: &[String]) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(&mut job, style, egui::FontSelection::Default, egui::Align::Center)
    };
    add(RichText::new(label_text(printer, queues)));
    if printer.serial_conflict {
        add(RichText::new(format!("\n{SERIAL_CONFLICT_LINE}")).color(WARNING));
    }
    job
}

/// The warning line of a printer whose serial number another printer
/// reports too.
const SERIAL_CONFLICT_LINE: &str = "duplicate serial number";

fn label_text(printer: &UsbPrinter, queues: &[String]) -> String {
    let name = if queues.is_empty() {
        "No Windows print queue".to_string()
    } else {
        queues.join(", ")
    };
    format!(
        "{name}\n{}  serial {}\n{} {:04X}:{:04X}",
        printer.usb_port.as_deref().unwrap_or("no USB port"),
        printer.serial.as_deref().unwrap_or("none"),
        printer.model.as_deref().unwrap_or("Unknown"),
        printer.vid,
        printer.pid,
    )
}

/// One line of the Windows ports panel: the USB port and the queues on it.
fn port_line(printer: &UsbPrinter, queues: &[String]) -> String {
    let port = printer.usb_port.as_deref().unwrap_or("no USB port");
    if queues.is_empty() {
        format!("{port}  (no queue)")
    } else {
        format!("{port}  {}", queues.join(", "))
    }
}

/// One row of the Dashboard's Current settings table.
#[derive(Debug, PartialEq, Eq)]
struct SettingRow {
    /// The setting's name in plain words.
    name: &'static str,
    value: String,
    /// The unit of a number (mm, lines, ...), else empty.
    unit: &'static str,
}

/// The rows of one section of the Current settings table: the same settings
/// and values the Dashboard listed before (queue settings are shown under
/// Windows queue settings instead), named in plain words, with a number's
/// unit in a column of its own.
fn setting_rows(app: &App, section: Section) -> Vec<SettingRow> {
    app.settings_by_section(section)
        .into_iter()
        .filter(|(id, _, _)| !rongta_settings::in_queue(id))
        .map(|(id, label, value)| match rongta_settings::def(id).map(|d| &d.kind) {
            Some(&(Kind::Number { unit, .. } | Kind::Signed { unit, .. })) if !unit.is_empty() => SettingRow {
                name: label,
                value: value.to_string(),
                unit,
            },
            _ => SettingRow {
                name: label,
                value: app.settings.display(id),
                unit: "",
            },
        })
        .collect()
}

/// The Dashboard's Current settings: one table per section, all with the
/// same columns (setting, value, unit). Returns each section's column x.
fn current_settings_table(ui: &mut egui::Ui, app: &App) -> Vec<[f32; 3]> {
    let sections: Vec<(&'static str, &'static str, Vec<SettingRow>)> = Section::ALL
        .into_iter()
        .map(|section| (section.label(), section.key(), setting_rows(app, section)))
        .filter(|(_, _, rows)| !rows.is_empty())
        .collect();
    settings_table_ui(ui, &sections)
}

/// The header of the settings table.
fn table_header() -> [RichText; 3] {
    [
        RichText::new("Setting").weak(),
        RichText::new("Value").weak(),
        RichText::new("Unit").weak(),
    ]
}

/// The width of one line of `text` at the current font and zoom.
fn text_width(ui: &egui::Ui, text: RichText) -> f32 {
    egui::WidgetText::from(text)
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Body,
        )
        .size()
        .x
}

/// The sections of a settings table with ONE set of column widths, like one
/// real table: each column is as wide as its widest cell (the header
/// included) across all sections, measured every frame from the text shown,
/// so another printer's longer names, values or units widen the columns and
/// they still line up. Nothing is assumed from a model
/// or a paper width. Returns the left x of each column in every section.
fn settings_table_ui(
    ui: &mut egui::Ui,
    sections: &[(&'static str, &'static str, Vec<SettingRow>)],
) -> Vec<[f32; 3]> {
    let mut widths = [0.0f32; 3];
    let mut widen = |ui: &egui::Ui, cells: [RichText; 3]| {
        for (width, text) in widths.iter_mut().zip(cells) {
            *width = width.max(text_width(ui, text));
        }
    };
    widen(ui, table_header());
    for (_, _, rows) in sections {
        for row in rows {
            widen(
                ui,
                [
                    RichText::new(row.name),
                    RichText::new(row.value.as_str()),
                    RichText::new(row.unit),
                ],
            );
        }
    }
    let mut columns = Vec::new();
    for (label, key, rows) in sections {
        ui.add_space(4.0);
        ui.label(RichText::new(*label).strong());
        let mut xs = [0.0f32; 3];
        egui::Grid::new(("current-settings", *key))
            .num_columns(3)
            .striped(true)
            .spacing([24.0, 4.0])
            .show(ui, |ui| {
                for (index, text) in table_header().into_iter().enumerate() {
                    xs[index] = table_cell(ui, widths[index], text);
                }
                ui.end_row();
                for row in rows {
                    table_cell(ui, widths[0], RichText::new(row.name));
                    table_cell(ui, widths[1], RichText::new(row.value.as_str()));
                    table_cell(ui, widths[2], RichText::new(row.unit));
                    ui.end_row();
                }
            });
        columns.push(xs);
    }
    columns
}

/// One cell of the settings table, exactly `width` wide, its text on one
/// line. Returns the cell's left x.
fn table_cell(ui: &mut egui::Ui, width: f32, text: RichText) -> f32 {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.add(egui::Label::new(text).extend());
        },
    )
    .response
    .rect
    .left()
}

/// Where a setting takes effect: the tags shown after its name, each with
/// its colour.
fn setting_tags(def: &SettingDef) -> Vec<(&'static str, Color32)> {
    let mut tags = Vec::new();
    if def.gpd != Gpd::Hidden {
        tags.push(("Windows property sheet", ACCENT));
    }
    if def.action {
        tags.push(("end-of-job action", TEXT_COLOR));
        return tags;
    }
    match def.apply {
        rongta_settings::Apply::EscPos => tags.push(("sent to printer", SUCCESS)),
        rongta_settings::Apply::Composite => {}
        rongta_settings::Apply::Stored => tags.push(("stored only, not sent", WEAK_TEXT)),
        rongta_settings::Apply::Config => tags.push(("sent with its group's Apply button", TEXT_COLOR)),
        rongta_settings::Apply::Unsupported => tags.push(("not supported on the RP332", ERROR)),
    }
    tags
}

/// The setting name and its parenthesised tags share one line, with each tag
/// in its own colour immediately after the name, as in "Baud rate (stored only,
/// not sent)".
fn setting_name_job(style: &egui::Style, def: &SettingDef) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut add = |text: RichText| {
        text.append_to(&mut job, style, egui::FontSelection::Default, egui::Align::Center)
    };
    add(RichText::new(def.label).strong());
    let tags = setting_tags(def);
    if !tags.is_empty() {
        add(RichText::new(" (").color(WEAK_TEXT));
        for (index, (tag, colour)) in tags.into_iter().enumerate() {
            if index > 0 {
                add(RichText::new(", ").color(WEAK_TEXT));
            }
            add(RichText::new(tag).color(colour));
        }
        add(RichText::new(")").color(WEAK_TEXT));
    }
    job
}

fn status_grid(ui: &mut egui::Ui, report: &StatusReport) {
    let flag = |ui: &mut egui::Ui, on: bool, text: &str| {
        if on {
            ui.colored_label(ERROR, text);
        } else {
            ui.colored_label(SUCCESS, format!("{text}: ok"));
        }
    };
    ui.label(RichText::new(report.summary()).strong());
    ui.add_space(6.0);
    egui::Grid::new("status")
        .num_columns(2)
        .spacing([24.0, 4.0])
        .show(ui, |ui| {
            ui.label("Printer");
            ui.horizontal(|ui| {
                if report.printer.online {
                    ui.colored_label(SUCCESS, "online");
                } else {
                    ui.colored_label(ERROR, "offline");
                }
                flag(ui, report.printer.waiting_recovery, "waiting recovery");
                flag(ui, report.printer.feed_button, "feed button");
                ui.label(
                    RichText::new(format!(
                        "drawer pin 3: {}",
                        if report.printer.drawer_pin3_high {
                            "high"
                        } else {
                            "low"
                        }
                    ))
                    .color(WEAK_TEXT),
                );
            });
            ui.end_row();
            ui.label("Offline cause");
            ui.horizontal(|ui| {
                flag(ui, report.offline.cover_open, "cover open");
                flag(ui, report.offline.paper_end, "paper end");
                flag(ui, report.offline.error, "error");
                flag(ui, report.offline.feeding_by_button, "feed button");
            });
            ui.end_row();
            ui.label("Error");
            ui.horizontal(|ui| {
                flag(ui, report.error.cutter_error, "cutter error");
                flag(ui, report.error.unrecoverable, "unrecoverable");
                flag(ui, report.error.auto_recoverable, "auto recoverable");
                flag(ui, report.error.recoverable, "recoverable");
            });
            ui.end_row();
            ui.label("Paper");
            ui.horizontal(|ui| {
                flag(ui, report.paper.near_end, "near end");
                flag(ui, report.paper.paper_end, "paper end");
            });
            ui.end_row();
        });
}

// ---------------------------------------------------------------------------
// Demo backend
// ---------------------------------------------------------------------------

struct DemoBackend {
    printers: Vec<UsbPrinter>,
}

impl DemoBackend {
    fn new() -> Self {
        let make = |serial: &str, port: u8, model: &str, vid: u16, pid: u16| {
            let path = format!(
                r"\\?\usb#vid_{vid:04x}&pid_{pid:04x}#5&2a5d1e1&0&{port}#{{28d78fad-5a12-11d1-ae5b-0000f803a8c2}}"
            );
            let instance = format!(r"USB\VID_{vid:04X}&PID_{pid:04X}\5&2a5d1e1&0&{port}");
            let id1284 =
                Ieee1284Id::parse(&format!("MFG:Rongta;MDL:{model};CMD:ESC/POS;SN:{serial};"));
            UsbPrinter::new(path, instance, vid, pid, Some(&id1284))
        };
        let mut printers = vec![
            make("DEMO0001", 1, "RP80", 0x0dd4, 0x0285),
            // Two clones with the same serial number.
            make("CLONE", 2, "RP80", 0x0dd4, 0x0285),
            make("CLONE", 3, "RP58", 0x0fe6, 0x811e),
        ];
        // What rongta_usb::enumerate() does for shared serials.
        for printer in printers.iter_mut().skip(1) {
            printer.serial_conflict = true;
            printer.id = printer.instance_id();
            printer.port_name = printer.id.port_name();
        }
        DemoBackend { printers }
    }
}

impl Backend for DemoBackend {
    fn printers(&mut self) -> Result<Vec<UsbPrinter>, String> {
        Ok(self.printers.clone())
    }
    fn open(&mut self, printer: &UsbPrinter) -> Result<Box<dyn Connection>, String> {
        #[cfg(test)]
        if FAIL_DEMO_OPEN.replace(false) {
            return Err("The simulated printer could not be opened.".into());
        }
        Ok(Box::new(DemoConnection {
            path: printer.path.clone(),
        }))
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_DEMO_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static FAIL_DEMO_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static DEMO_WRITES: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}

struct DemoConnection {
    path: String,
}

impl Connection for DemoConnection {
    fn write_all(&mut self, _data: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if FAIL_DEMO_WRITE.replace(false) {
            return Err("The simulated write failed.".into());
        }
        #[cfg(test)]
        DEMO_WRITES.with_borrow_mut(|writes| writes.push(_data.to_vec()));
        Ok(())
    }
    fn query(&mut self, data: &[u8], _timeout: Duration) -> Result<Vec<u8>, String> {
        // Valid DLE EOT answers (fixed bits 0x12): online, no errors,
        // paper near end.
        let request = data.last().copied().unwrap_or(0);
        Ok(vec![match request {
            4 => 0x1E,
            _ => 0x12,
        }])
    }
    fn device_path(&self) -> &str {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::is_status_byte;
    use rongta_settings::{PrinterSettings, SETTING_DEFS};

    #[test]
    fn queue_tool_treats_an_option_as_a_literal_queue_name() {
        let args = queue_tool_args("--all-users", &[("x", "1".into()), ("y", "2".into())]);
        assert_eq!(
            args,
            ["queue-settings", "--set", "x=1", "--set", "y=2", "--all-users", "--", "--all-users"]
        );
    }

    #[test]
    fn queue_tool_error_shows_the_verified_command() {
        let args = queue_tool_args("a'b & $(x)\u{2019}", &[("x", "1".into()), ("y", "2".into())]);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(
            queue_tool_error(5, r"Z:\Test Files\Wrongta\wrongta-tool.exe", &args),
            "The queue settings tool exited with code 5. To see the reason, run this command \
             in PowerShell as administrator.\n\n\
             & 'Z:\\Test Files\\Wrongta\\wrongta-tool.exe' 'queue-settings' '--set' 'x=1' '--set' 'y=2' \
             '--all-users' '--' ('a''b & $(x)' + [char]8217 + '')"
        );
    }

    /// Headless demo GUI with its settings in a private folder.
    fn demo_gui(tag: &str) -> RongtaGui {
        let mut gui = RongtaGui::headless(true);
        let dir =
            std::env::temp_dir().join(format!("wrongta-gui-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        gui.app.settings_dir = dir;
        gui
    }

    #[test]
    fn queue_panel_keeps_only_real_changes() {
        let mut panel = QueuePanel::default();
        panel.set_edit("buzzer", "V1".into(), Some("V0"));
        panel.set_edit("drawer_kick", "V1".into(), Some("V0"));
        assert_eq!(panel.edit("buzzer"), Some("V1"));
        assert!(panel.has_property_edits());
        // Back to the queue's own value: no change left.
        panel.set_edit("drawer_kick", "V0".into(), Some("V0"));
        assert_eq!(panel.edit("drawer_kick"), None);
        assert!(!panel.has_property_edits());
        panel.set_edit("buzzer", "V2".into(), Some("V0"));
        assert_eq!(panel.edits, vec![("buzzer", "V2".to_string())]);
    }

    /// The ticket models a Windows queue with one feature per known queue
    /// setting and the options Windows lists for each. The settings are Paper
    /// Cut, Feed after print, Buzzer, Code page, Font, Chinese mode, Left
    /// margin, Alignment and White on black.
    fn real_shaped_features() -> Vec<rongta_app::queue::QueueFeature> {
        use rongta_app::queue::{QueueFeature, QueueOption};
        let option = |name: &str, label: &str| QueueOption {
            ns: "ns0000".into(),
            name: name.into(),
            label: label.into(),
        };
        Section::ALL
            .into_iter()
            .flat_map(defs_in)
            .filter(|d| d.in_queue())
            .map(|d| QueueFeature {
                id: d.id,
                ns: "ns0000".into(),
                name: d.id.into(),
                label: d.label.to_string(),
                options: vec![option("V0", "Off"), option("V1", "On"), option("V2", "Long beep")],
            })
            .collect()
    }

    fn settings(buzzer: &str, level: u32) -> rongta_app::queue::QueueSettings {
        rongta_app::queue::QueueSettings {
            features: real_shaped_features(),
            // Every feature has a value, as on a real queue.
            selected: real_shaped_features()
                .iter()
                .map(|f| match f.id {
                    "buzzer" => (f.id, buzzer.to_string()),
                    "cut_mode" => (f.id, "NoCut".to_string()),
                    _ => (f.id, "V0".to_string()),
                })
                .collect(),
            level,
        }
    }

    /// On USB001, the current user's buzzer setting is Long beep (V2),
    /// and the default for all users is Off (V0).
    fn usb001_queue_view(default: Result<rongta_app::queue::QueueSettings, String>) -> QueueView {
        QueueView {
            queue: "Q".into(),
            ticket: settings("V2", 9),
            default,
            props: Ok(rongta_app::printer_props::PrinterProps {
                values: vec![("drawer_kick", "V0".into()), ("panel_buttons", "V1".into())],
            }),
        }
    }

    #[test]
    fn a_save_for_every_user_is_checked_against_the_default() {
        let view = usb001_queue_view(Ok(settings("V0", 8)));
        let wanted = vec![("buzzer", "V2".to_string())];
        // This user's own settings have V2, the default does not: a save for
        // every user that did not reach the default is reported.
        assert!(not_taken_in(&view, &wanted, false).is_empty());
        let missing = not_taken_in(&view, &wanted, true);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("the default for every user has V0"), "{missing:?}");
        // Printer properties are compared in both scopes.
        let props = vec![("drawer_kick", "V1".to_string())];
        assert_eq!(not_taken_in(&view, &props, true).len(), 1);
        assert!(not_taken_in(&view, &[("panel_buttons", "V1".to_string())], true).is_empty());
        // A default that cannot be read is never taken as saved.
        let unread = usb001_queue_view(Err("GetPrinter level 8 failed (error 5)".into()));
        let missing = not_taken_in(&unread, &wanted, true);
        assert_eq!(missing.len(), 1);
        assert!(missing[0].contains("cannot read"), "{missing:?}");
        assert!(unread.ticket_for(true).is_err());
        assert_eq!(unread.ticket_for(false).unwrap().selected("buzzer"), Some("V2"));
    }

    #[test]
    fn edits_follow_the_scope_shown() {
        // In the every-user view the current value is the default's (V0), so
        // choosing Long beep there is an edit even though this user's own
        // settings already have it.
        let view = usb001_queue_view(Ok(settings("V0", 8)));
        let mut panel = QueuePanel::default();
        let current = view.ticket_for(true).unwrap().selected("buzzer");
        panel.set_edit("buzzer", "V2".into(), current);
        assert_eq!(panel.edit("buzzer"), Some("V2"));
        let current = view.ticket_for(false).unwrap().selected("buzzer");
        panel.set_edit("buzzer", "V2".into(), current);
        assert_eq!(panel.edit("buzzer"), None);
    }

    #[test]
    fn demo_mode_reads_no_windows_queue() {
        let mut gui = demo_gui("queue");
        gui.queue_refresh();
        assert!(matches!(gui.queue_panel.queue, Some(Err(_))));
        assert!(gui.jobs.is_idle());
    }

    #[test]
    fn logo_check_selects_the_first_available_printer_in_memory() {
        for count in [0, 1, 3] {
            let mut gui = RongtaGui::headless(true);
            gui.app.printers.reverse();
            gui.app.printers.truncate(count);
            assert_eq!(gui.app.printers.len(), count);
            gui.app.selected = None;
            let expected = if count == 0 {
                DemoBackend::new().printers
            } else {
                gui.app.printers.clone()
            };
            let sample = gui.prepare_logo_check().unwrap();
            assert_eq!(gui.app.printers, expected);
            assert_eq!(gui.app.selected, Some(0));
            assert_eq!(sample.printer, expected[0]);
            assert!(gui.logo_drafts[&sample.printer.port_name].list == sample.list);
            assert!(gui.jobs.is_idle());
        }
    }

    #[test]
    fn every_page_renders_headless() {
        self_check(true).unwrap();

        let (mut gui, _, _) = logo_gui("logo_render");
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(900.0, 560.0));
        let mut output = ctx.run_ui(sized(900.0, 560.0), |ui| gui.draw(ui));
        output.textures_delta.clear();
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
        let mut labels = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        });
        assert!(labels.any(|label| label == "Stored logos"));
        assert!(labels.any(|label| label.starts_with("Slot 1") && label.contains("sample.png")));
    }

    #[test]
    fn setting_table_is_visible_to_the_ui() {
        // Every definition must be renderable, i.e. have a value in defaults.
        let settings = PrinterSettings::default();
        for def in SETTING_DEFS {
            assert!(settings.get(def.id).is_some(), "no default for {}", def.id);
        }
    }

    #[test]
    fn demo_printers_are_unique_and_flag_shared_serials() {
        let gui = demo_gui("unique");
        let printers = &gui.app.printers;
        assert_eq!(printers.len(), 3);
        for (i, a) in printers.iter().enumerate() {
            for b in &printers[i + 1..] {
                assert_ne!(a.port_name, b.port_name);
                assert_ne!(a.id, b.id);
            }
        }
        assert!(!printers[0].serial_conflict);
        assert!(printers[1].serial_conflict && printers[2].serial_conflict);
        // With several printers, the GUI selects the first so the list marks
        // the printer whose settings are shown.
        assert_eq!(gui.app.selected, Some(0));
    }

    #[test]
    fn the_list_always_marks_the_printer_shown() {
        assert_eq!(printer_to_show(3, None, false), Some(0));
        assert_eq!(printer_to_show(3, Some(2), false), Some(2));
        assert_eq!(printer_to_show(3, Some(2), true), Some(2));
        assert_eq!(printer_to_show(0, None, false), None);
        // A stale index is never kept.
        assert_eq!(printer_to_show(2, Some(5), false), Some(0));
        // Unsaved edits of a printer that went away are not laid over another.
        assert_eq!(printer_to_show(2, None, true), None);

        // On open: settings shown and the first printer marked.
        let mut gui = demo_gui("marked");
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.loaded_port.as_deref(), Some(gui.app.printers[0].port_name.as_str()));
        // Another refresh keeps the printer chosen by hand.
        gui.select_printer(2);
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.app.selected, Some(2));
        assert_eq!(gui.loaded_port.as_deref(), Some(gui.app.printers[2].port_name.as_str()));
        // The chosen printer went away with no edits: the first is marked
        // and its settings are the ones loaded.
        let printers = vec![gui.app.printers[0].clone(), gui.app.printers[1].clone()];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers.clone()), Ok(Vec::new())));
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.loaded_port.as_deref(), Some(printers[0].port_name.as_str()));
        // It went away with unsaved edits: they are kept, nothing is marked,
        // and nothing claims to be a printer's settings.
        gui.select_printer(1);
        gui.app.set_setting("buzzer", SettingValue::Number(1)).ok();
        gui.app.dirty = true;
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(vec![printers[0].clone()]), Ok(Vec::new())));
        assert_eq!(gui.app.selected, None);
        assert!(gui.app.has_unsaved_changes());
        assert_eq!(gui.loaded_port, None);
    }

    #[test]
    fn the_queue_settings_have_a_settings_tab_of_their_own() {
        let mut gui = demo_gui("queuetab");
        gui.tab = Tab::Settings;
        assert!(!gui.settings_queue_tab);
        let ctx = egui::Context::default();
        for queue_tab in [true, false] {
            gui.settings_queue_tab = queue_tab;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
            output.textures_delta.clear();
            assert_eq!(gui.settings_queue_tab, queue_tab);
        }
        // The section of the saved settings is kept while the queue tab shows.
        gui.settings_section = Section::Paper;
        gui.settings_queue_tab = true;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
        assert_eq!(gui.settings_section, Section::Paper);
    }

    /// What the queue tab's read of `printer`'s queue gives with `queues`
    /// as Windows lists them (the job's own steps, without Windows).
    fn queue_read(printer: &UsbPrinter, queues: &[QueueInfo]) -> QueueOutcome {
        let (first, others) = queue_of_printer(queues, printer);
        let view = first.as_ref().map(|name| {
            let mut view = usb001_queue_view(Ok(settings("V0", 8)));
            view.queue = name.clone();
            Ok(view)
        });
        QueueOutcome {
            port: printer.port_name.clone(),
            queue: Some(Ok(first)),
            others,
            queues: Some(queues.to_vec()),
            saved: None,
            view,
            message: None,
            written: Vec::new(),
        }
    }

    fn draw_once(gui: &mut RongtaGui, ctx: &egui::Context, input: egui::RawInput) {
        let mut output = ctx.run_ui(input, |ui| gui.draw(ui));
        output.textures_delta.clear();
    }

    /// The Windows queue settings tab follows the printer selection on the
    /// left and has no separate drop-down.
    #[test]
    fn the_queue_tab_shows_the_queue_of_the_printer_selected_on_the_left() {
        let mut gui = demo_gui("queuefollows");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
            rongta_queue("Second on USB003", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
        // By port, never by name: each printer's own queue, the first of
        // several, and none for a printer without one.
        assert_eq!(
            queue_of_printer(&queues, &gui.app.printers[0]),
            (Some("BackCounter".to_string()), Vec::new())
        );
        assert_eq!(
            queue_of_printer(&queues, &gui.app.printers[1]),
            (Some("ReceiptPrinter_2".to_string()), vec!["Second on USB003".to_string()])
        );
        assert_eq!(queue_of_printer(&queues, &gui.app.printers[2]), (None, Vec::new()));
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        let ctx = egui::Context::default();
        for index in [0usize, 1, 0] {
            // No unsaved edits: the switch happens at once.
            gui.request_select(index);
            assert_eq!(gui.app.selected, Some(index));
            assert!(gui.confirm.is_none());
            assert!(gui.queue_panel.queue.is_none(), "a new selection reads its own queue");
            let printer = gui.app.printers[index].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            let own = queue_of_printer(&queues, &printer).0;
            assert_eq!(gui.queue_panel.queue, Some(Ok(own.clone())));
            let shown = match &gui.queue_panel.view {
                Some(Ok(view)) => Some(view.queue.clone()),
                _ => None,
            };
            assert_eq!(shown, own);
            draw_once(&mut gui, &ctx, egui::RawInput::default());
            assert_eq!(gui.app.selected, Some(index));
        }
        // A read that finishes for a printer no longer selected is not shown.
        let other = gui.app.printers[1].clone();
        gui.finish_queue_job(queue_read(&other, &queues));
        assert_eq!(gui.queue_panel.queue, Some(Ok(Some("BackCounter".to_string()))));
        // The same for a save's read-back of another queue: only its message.
        let mut saved = queue_read(&other, &queues);
        saved.port = gui.app.printers[0].port_name.clone();
        saved.queue = None;
        saved.saved = Some("ReceiptPrinter_2".into());
        saved.message = Some(("Saved the settings of ReceiptPrinter_2".into(), true));
        gui.finish_queue_job(saved);
        let shown = match &gui.queue_panel.view {
            Some(Ok(view)) => Some(view.queue.clone()),
            _ => None,
        };
        assert_eq!(shown.as_deref(), Some("BackCounter"));
        assert!(gui.queue_panel.status.is_none());
        // A queue renamed in Windows: Refresh makes the tab read it again.
        let renamed = vec![rongta_queue("Front counter", "USB001")];
        let listed = gui.app.printers.clone();
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(listed), Ok(renamed)));
        assert!(gui.queue_panel.queue.is_none());
        // No queue picker exists in the program (it was a ComboBox with
        // this id).
        assert!(!include_str!("gui.rs").contains(concat!("\"queue", "_pick\"")));
    }

    #[test]
    fn a_printer_without_a_windows_queue_says_so_in_the_queue_tab() {
        let mut gui = demo_gui("noqueue");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
        gui.select_printer(2);
        let printer = gui.app.printers[2].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert!(gui.queue_panel.view.is_none());
        let ctx = egui::Context::default();
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = true;
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        gui.tab = Tab::Dashboard;
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        // Still no queue, and the printer stays selected.
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert_eq!(gui.app.selected, Some(2));
    }

    #[test]
    fn queue_jobs_preserve_edits_made_after_they_started() {
        let mut gui = demo_gui("queuejobs");
        let printer = on_usb_ports(&mut gui).remove(0);
        let queues = [rongta_queue("Q", "USB001")];
        let read = queue_read(&printer, &queues);
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.finish_queue_job(read);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));

        gui.queue_panel.set_edit("drawer_kick", "V1".into(), Some("V0"));
        let mut save = queue_read(&printer, &queues);
        save.queue = None;
        save.saved = Some(queues[0].name.clone());
        save.written = gui.queue_panel.edits.clone();
        gui.queue_panel.set_edit("buzzer", "V0".into(), Some("V2"));
        gui.queue_panel.set_edit("panel_buttons", "V0".into(), Some("V1"));
        gui.finish_queue_job(save);
        assert_eq!(gui.queue_panel.edit("drawer_kick"), None);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V0"));
        assert_eq!(gui.queue_panel.edit("panel_buttons"), Some("V0"));
    }

    #[test]
    fn a_save_completed_during_disconnection_clears_only_matching_edits() {
        let mut gui = demo_gui("disconnected_save");
        let printers = on_usb_ports(&mut gui);
        let queues = [rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.queue_panel.set_edit("drawer_kick", "V1".into(), Some("V0"));
        let mut save = queue_read(&printers[0], &queues);
        save.queue = None;
        save.queues = None;
        save.saved = Some(queues[0].name.clone());
        let saved_view = save.view.as_mut().unwrap().as_mut().unwrap();
        saved_view.default = Ok(settings("V1", 8));
        saved_view.props.as_mut().unwrap().values[0] = ("drawer_kick", "V1".into());
        save.written = gui.queue_panel.edits.clone();
        gui.queue_panel.set_edit("buzzer", "V0".into(), Some("V2"));
        gui.queue_panel.set_edit("panel_buttons", "V1".into(), Some("V0"));
        gui.printers_read("Refresh", Vec::new());
        assert_eq!(gui.queue_panel.missing_port.as_ref(), Some(&save.port));
        gui.finish_queue_job(save);
        gui.printers_read("Refresh", printers);
        assert_eq!(gui.app.selected, Some(0));
        let view = gui.queue_panel.view.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(view.ticket_for(true).unwrap().selected("buzzer"), Some("V1"));
        assert_eq!(view.props.as_ref().unwrap().value("drawer_kick"), Some("V1"));
        assert_eq!(gui.queue_panel.edit("drawer_kick"), None);
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V0"));
        assert_eq!(gui.queue_panel.edit("panel_buttons"), Some("V1"));
    }

    #[test]
    fn removal_clears_edits_only_when_a_fresh_list_confirms_deletion() {
        let mut gui = demo_gui("removal_edits");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));

        // Supply the Windows results in place of the demo backend's empty list.
        for list in [Err("Access denied.".into()), Ok(queues.clone())] {
            gui.finish_windows_task(RongtaGui::removal_outcome(Err("Access denied.".into())));
            let done = gui.jobs.rx.try_recv().unwrap();
            gui.jobs.running.remove(&done.key);
            gui.finish_job("Refresh", JobOutput::Enumerated(Ok(Vec::new()), list));
            assert_eq!(gui.queue_panel.queue, Some(Ok(Some(queues[0].name.clone()))));
            assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
        }

        gui.finish_windows_task(RongtaGui::removal_outcome(Ok(vec![queues[0].name.clone()])));
        gui.poll_jobs();
        assert!(gui.queue_panel.queue.is_none());
        assert!(gui.queue_panel.view.is_none());
        assert!(gui.queue_panel.edits.is_empty());
    }

    #[test]
    fn queue_removal_refreshes_the_list_even_after_an_error() {
        let mut gui = demo_gui("removal");
        for result in [Ok(Vec::new()), Err("Access denied.".to_string())] {
            gui.windows_queues = Ok(vec![rongta_queue("Q", "USB001")]);
            gui.finish_windows_task(RongtaGui::removal_outcome(result));
            assert!(gui.jobs.is_running(&JobKey::Enumerate));
            gui.poll_jobs();
            assert_eq!(gui.windows_queues, Ok(Vec::new()));
        }
    }

    #[test]
    fn first_refresh_keeps_queue_edits_when_only_another_printer_remains() {
        let mut gui = demo_gui("single_remaining");
        let printers = on_usb_ports(&mut gui);
        gui.printers_read("Refresh", printers.clone());
        assert_eq!(gui.app.selected, Some(0));
        assert!(!gui.app.has_unsaved_changes());
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        gui.printers_read("Refresh", vec![printers[1].clone()]);
        assert_eq!(gui.app.selected, None);
        assert!(!gui.app.has_unsaved_changes());
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
    }

    #[test]
    fn queue_refresh_clears_stale_data_without_a_selection() {
        let mut gui = demo_gui("no_selection");
        gui.app.selected = None;
        gui.queue_panel.view = Some(Err(String::new()));
        gui.queue_panel.others.push(String::new());
        gui.queue_refresh();
        assert_eq!(gui.queue_panel.queue, Some(Ok(None)));
        assert!(gui.queue_panel.view.is_none());
        assert!(gui.queue_panel.others.is_empty());
    }

    #[test]
    fn queue_edits_follow_a_disconnected_printer_across_refreshes() {
        let mut gui = demo_gui("reconnect");
        let printers = on_usb_ports(&mut gui);
        let queues = [rongta_queue("Q", "USB001")];
        gui.printers_read("Refresh", printers.clone());
        gui.finish_queue_job(queue_read(&printers[0], &queues));
        gui.queue_panel.set_edit("buzzer", "V1".into(), Some("V2"));
        for remaining in [printers[1..].to_vec(), vec![printers[1].clone()], Vec::new()] {
            gui.printers_read("Refresh", remaining);
            assert_eq!(gui.app.selected, None);
            gui.queue_refresh();
            gui.queue_save();
            assert!(gui.jobs.is_idle());
            assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
            if !gui.app.printers.is_empty() {
                gui.request_select(0);
                assert!(matches!(gui.confirm.take(), Some(Confirm::SwitchPrinter(..))));
                assert_eq!(gui.app.selected, None);
            }
        }
        gui.printers_read("Refresh", vec![printers[1].clone(), printers[0].clone()]);
        assert_eq!(gui.app.selected, Some(1));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V1"));
        assert!(matches!(gui.queue_panel.view, Some(Ok(_))));
    }

    #[test]
    fn switching_printers_with_unsaved_queue_edits_asks_first() {
        let mut gui = demo_gui("queueedits");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers.clone()), Ok(queues.clone())));
        gui.select_printer(0);
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        gui.queue_panel.set_edit("buzzer", "V2".into(), Some("V0"));
        assert!(!gui.app.has_unsaved_changes());
        gui.request_select(1);
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V2"));
        assert_eq!(
            gui.confirm,
            Some(Confirm::SwitchPrinter(
                gui.app.printers[1].port_name.clone(),
                gui.printer_name(&gui.app.printers[1])
            ))
        );
        // The question shows (it offers no "Save, then switch" for queue
        // edits) and nothing changes until it is answered.
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, egui::RawInput::default());
        assert!(gui.confirm.is_some());
        assert_eq!(gui.app.selected, Some(0));
        // A Refresh keeps the edits and the queue shown.
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        assert_eq!(gui.queue_panel.edit("buzzer"), Some("V2"));
        assert_eq!(gui.queue_panel.queue, Some(Ok(Some("BackCounter".to_string()))));
        // Discard changes: the switch reads the new printer's own queue.
        gui.confirm = None;
        gui.select_printer(1);
        assert!(gui.queue_panel.edits.is_empty());
        assert!(gui.queue_panel.queue.is_none());
    }

    /// Send now, Save, Load and Defaults appear below the settings without
    /// scrolling. The queue tab omits these buttons.
    #[test]
    fn the_saved_settings_buttons_are_under_the_settings_and_always_visible() {
        let mut gui = demo_gui("buttonbar");
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        // The window's first size and its smallest one.
        for size in [egui::vec2(1180.0, 760.0), egui::vec2(900.0, 560.0)] {
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            for section in Section::ALL {
                gui.settings_section = section;
                gui.settings_queue_tab = false;
                draw_once(&mut gui, &ctx, input());
                let Some(layout) = gui.settings_layout else {
                    panic!("{}: the saved settings were not drawn", section.label());
                };
                let what = format!("{} at {size:?}: {layout:?}", section.label());
                // Under every setting.
                assert!(layout.buttons.min.y >= layout.settings.max.y, "{what}");
                // Inside the page and the window: visible without scrolling.
                assert!(layout.buttons.min.y >= layout.page.min.y, "{what}");
                assert!(layout.buttons.max.y <= layout.page.max.y + 0.5, "{what}");
                assert!(layout.buttons.max.y <= size.y + 0.5, "{what}");
                assert!(layout.buttons.height() > 0.0, "{what}");
            }
            // The Windows queue settings tab has its own buttons: no bar.
            gui.settings_queue_tab = true;
            draw_once(&mut gui, &ctx, input());
            assert!(gui.settings_layout.is_none());
        }
    }

    /// The button bar follows each tab's settings with normal spacing, so it
    /// moves between tabs without leaving an empty band. Tabs scroll only
    /// when the settings and bar cannot fit together. All tabs fit without
    /// scrolling at 1920x1080, 1031x1365, 1077x1340 and 3440x1440.
    #[test]
    fn the_settings_bar_sits_right_under_each_tab_and_no_tab_scrolls() {
        for (name, w, h, zoom) in [
            ("1920x1080", 1920.0, 1080.0, 1.0),
            ("1031x1365", 1031.0, 1365.0, 1.0),
            ("1077x1340", 1077.0, 1340.0, 1.0),
            ("3440x1440", 3440.0, 1440.0, 1.0),
            ("1920x1080 at 150%", 1280.0, 720.0, 1.5),
            ("900x560", 900.0, 560.0, 1.0),
        ] {
            let mut gui = demo_gui("barunder");
            let printers = on_usb_ports(&mut gui);
            let queues = vec![
                rongta_queue("BackCounter", "USB001"),
                rongta_queue("ReceiptPrinter_2", "USB003"),
            ];
            gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
            let printer = gui.app.printers[0].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            gui.tab = Tab::Settings;
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut scrolling: Vec<&str> = Vec::new();
            let mut tabs: Vec<(&str, Section, Part, bool)> =
                settings_tabs().into_iter().map(|(s, p)| (tab_label(s, p), s, p, false)).collect();
            tabs.push(("Windows queue settings", Section::Base, Part::All, true));
            for (tab, section, part, queue_tab) in tabs {
                gui.settings_section = section;
                gui.settings_part = part;
                gui.settings_queue_tab = queue_tab;
                gui.settings_gap = None;
                draw_once(&mut gui, &ctx, sized(w, h));
                draw_once(&mut gui, &ctx, sized(w, h));
                if !queue_tab {
                    let layout = gui.settings_layout.unwrap();
                    assert!(layout.buttons.min.y >= layout.settings.max.y, "{name}: {tab} under the settings");
                    assert!(layout.buttons.max.y <= h + 0.5, "{name}: {tab} visible");
                }
                let gap = gui.settings_gap.unwrap();
                if gui.settings_scrolls == Some(true) {
                    scrolling.push(tab);
                } else {
                    // Right under the tab's own settings: no empty band.
                    assert!((-0.5..=12.0).contains(&gap), "{name}: {tab}: the bar is {gap} under its settings");
                }
            }
            eprintln!("{name}: tabs that scroll: {scrolling:?}");
            if matches!(name, "1920x1080" | "1031x1365" | "1077x1340" | "3440x1440") {
                assert!(scrolling.is_empty(), "{name}: these tabs scroll: {scrolling:?}");
            }
        }
    }

    /// The GUI assigns each Communication setting to exactly one tab. Serial
    /// contains the five serial settings, and Network contains the rest and
    /// the network Apply group. All retain rongta_settings::Section::Communication,
    /// which maps to [communication] in the INI file.
    #[test]
    fn communication_is_shown_as_serial_and_network_tabs() {
        let ids: Vec<&str> = defs_in(Section::Communication)
            .filter(|d| !d.in_queue())
            .map(|d| d.id)
            .collect();
        let serial: Vec<&str> = ids.iter().copied().filter(|id| Part::Serial.shows(id)).collect();
        let network: Vec<&str> = ids.iter().copied().filter(|id| Part::Network.shows(id)).collect();
        let wifi: Vec<&str> = ids.iter().copied().filter(|id| WIFI_IDS.contains(id)).collect();
        assert_eq!(serial, SERIAL_IDS.to_vec());
        assert_eq!(wifi, WIFI_IDS.to_vec());
        assert_eq!(
            network,
            vec![
                "network_dhcp",
                "network_ip",
                "network_mask",
                "network_gateway",
                "network_duplex",
                "network_mac",
                "network_port"
            ]
        );
        assert_eq!(serial.len() + network.len() + wifi.len(), ids.len());
        let labels: Vec<&str> = settings_tabs().into_iter().map(|(s, p)| tab_label(s, p)).collect();
        assert!(
            labels.contains(&"Serial") && labels.contains(&"Network") && !labels.contains(&"Wi-Fi"),
            "{labels:?}"
        );
        assert!(!labels.contains(&"Communication"), "{labels:?}");
        for id in &ids {
            assert_eq!(rongta_settings::def(id).unwrap().section, Section::Communication, "{id}");
        }
    }

    /// The Ethernet and MAC Apply groups in Communication appear only in the
    /// Network tab's Ethernet view. Neither group contains Wi-Fi settings.
    /// The split affects only the GUI, so each group sends identical bytes
    /// before and after every Settings tab has been displayed.
    #[test]
    fn the_network_apply_groups_and_their_bytes_are_unchanged_by_the_tabs() {
        use rongta_settings::ConfigGroup;
        for group in ConfigGroup::ALL {
            for id in group.ids() {
                assert!(!WIFI_IDS.contains(id), "{group:?} holds {id}");
            }
        }
        let comm = Section::Communication;
        for group in [ConfigGroup::Ethernet, ConfigGroup::EthernetMac] {
            assert!(group_on_tab(group, comm, Part::Network), "{group:?}");
            assert!(!group_on_tab(group, comm, Part::Serial), "{group:?}");
            // The same group as on the one Communication tab before the split.
            assert!(group_on_tab(group, comm, Part::All), "{group:?}");
        }
        let mut gui = demo_gui("applybytes");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(Vec::new())));
        gui.app.selected = Some(0);
        let frames = |gui: &RongtaGui| -> Vec<String> {
            ConfigGroup::ALL
                .into_iter()
                .map(|group| format!("{group:?}: {:?}", gui.app.settings.group_frames(group)))
                .collect()
        };
        let before = frames(&gui);
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        for (section, part) in settings_tabs() {
            gui.settings_section = section;
            gui.settings_part = part;
            draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        }
        assert_eq!(frames(&gui), before);
    }

    /// A single Network tab shows only Ethernet settings on printers without
    /// Wi-Fi, such as the RP332. The switch between Ethernet and Wi-Fi
    /// settings appears only on models known to support Wi-Fi.
    #[test]
    fn the_network_tab_shows_wifi_only_on_a_printer_with_wifi() {
        let ethernet = vec![
            "network_dhcp",
            "network_ip",
            "network_mask",
            "network_gateway",
            "network_duplex",
            "network_mac",
            "network_port",
        ];
        let mut gui = demo_gui("networktab");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(Vec::new())));
        gui.app.selected = Some(0);
        assert!(!gui.wifi_capable(), "the demo printer has no Wi-Fi");
        assert!(!model_has_wifi(Some("RP332")) && !model_has_wifi(None));
        gui.tab = Tab::Settings;
        gui.settings_section = Section::Communication;
        gui.settings_part = Part::Network;
        gui.settings_queue_tab = false;
        let ctx = egui::Context::default();
        let rows = |gui: &RongtaGui| gui.settings_rows.iter().map(|(id, _)| *id).collect::<Vec<_>>();
        // Without Wi-Fi: Ethernet only, even when the switch's state says Wi-Fi.
        gui.network_wifi = true;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), ethernet);
        // A printer with Wi-Fi: the switch picks Ethernet or Wi-Fi.
        gui.wifi_override = Some(true);
        gui.network_wifi = false;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), ethernet);
        gui.network_wifi = true;
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(rows(&gui), WIFI_IDS.to_vec());
    }

    /// A setting's tags sit in parentheses immediately after its
    /// name, on the same line ("Baud rate (stored only, not sent)").
    #[test]
    fn a_settings_tags_sit_in_parentheses_after_its_name() {
        let style = egui::Style::default();
        let mut tagged = 0;
        let mut stored = 0;
        for section in Section::ALL {
            for def in defs_in(section) {
                let job = setting_name_job(&style, def);
                let tags: Vec<&str> = setting_tags(def).into_iter().map(|(tag, _)| tag).collect();
                let want = if tags.is_empty() {
                    def.label.to_string()
                } else {
                    tagged += 1;
                    format!("{} ({})", def.label, tags.join(", "))
                };
                assert_eq!(job.text, want);
                assert!(!job.text.contains('\n'), "{}", job.text);
                if tags.contains(&"stored only, not sent") {
                    stored += 1;
                }
            }
        }
        assert!(tagged > 0 && stored > 0, "tagged {tagged}, stored {stored}");
    }

    /// The fixture reproduces the settings shown for a real Windows queue
    /// so the test covers those settings on the queue tab.
    #[test]
    fn the_queue_test_ticket_is_real_shaped() {
        let features = real_shaped_features();
        assert!(features.len() >= 9, "{}", features.len());
        assert!(features.iter().any(|f| f.id == "buzzer"), "{features:?}");
        assert!(features.iter().any(|f| f.id == "cut_mode"), "{features:?}");
    }

    /// Both selected and unselected entries in the Printers list span the
    /// full column width.
    #[test]
    fn the_printer_list_entries_are_the_full_width_of_the_column() {
        let mut gui = demo_gui("listwidth");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        gui.app.selected = Some(0);
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert_eq!(gui.printer_rows.len(), gui.app.printers.len());
        for (rect, width) in &gui.printer_rows {
            assert!(rect.width() >= width - 0.5, "entry {rect:?} narrower than the column {width}");
        }
    }

    /// The Dashboard Port line displays the USB port and Windows printer
    /// name. The generated port name stays internal.
    #[test]
    fn the_dashboard_port_line_names_the_usb_port_and_the_windows_printer() {
        let mut gui = demo_gui("portline");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![
            rongta_queue("BackCounter", "USB001"),
            rongta_queue("ReceiptPrinter_2", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues)));
        gui.app.selected = Some(1);
        let rows = gui.identity_rows();
        let port = rows.iter().find(|(label, _)| *label == "Port").map(|(_, v)| v.clone());
        assert_eq!(port.as_deref(), Some("USB003  ReceiptPrinter_2"), "{rows:?}");
        assert!(rows.iter().all(|(_, v)| !v.starts_with("RongtaUSB PORT")), "{rows:?}");
    }

    /// The Current settings sections share one set of
    /// column widths, each as wide as the widest entry of its column across
    /// all sections, measured from the text (a printer with longer names,
    /// values or units widens them and they still line up).
    #[test]
    fn the_current_settings_columns_line_up_across_sections() {
        let mut gui = demo_gui("columns");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(Vec::new())));
        gui.app.selected = Some(0);
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        let demo = gui.current_settings_columns.clone();
        assert!(demo.len() >= 2, "{demo:?}");
        for c in &demo {
            for k in 0..3 {
                assert!((c[k] - demo[0][k]).abs() < 0.5, "demo data: {demo:?}");
            }
        }
        let short = vec![(
            "Base",
            "base",
            vec![SettingRow { name: "Speed", value: "3".into(), unit: "mm" }],
        )];
        let long = vec![
            ("Base", "base", vec![SettingRow { name: "Speed", value: "3".into(), unit: "mm" }]),
            (
            "Another model",
            "another",
            vec![SettingRow {
                name: "A much longer setting name of another printer model",
                value: "a value text that is far longer than any RP332 value".into(),
                unit: "dots per millimetre",
            }],
            ),
        ];
        let mut short_columns = Vec::new();
        let mut long_columns = Vec::new();
        let mut output = ctx.run_ui(sized(1920.0, 1080.0), |ui| short_columns = settings_table_ui(ui, &short));
        output.textures_delta.clear();
        let mut output = ctx.run_ui(sized(1920.0, 1080.0), |ui| long_columns = settings_table_ui(ui, &long));
        output.textures_delta.clear();
        assert_eq!(long_columns.len(), 2);
        for k in 0..3 {
            assert!((long_columns[0][k] - long_columns[1][k]).abs() < 0.5, "{long_columns:?}");
        }
        // The columns grow to the longest entry.
        assert!(long_columns[0][1] - long_columns[0][0] > short_columns[0][1] - short_columns[0][0] + 100.0);
        assert!(long_columns[0][2] - long_columns[0][1] > short_columns[0][2] - short_columns[0][1] + 100.0);
    }


    #[test]
    fn closing_waits_only_for_jobs_that_must_finish() {
        let mut gui = demo_gui("close_windows");
        let ctx = egui::Context::default();
        for (must_finish, running) in [(true, true), (false, true), (true, false)] {
            let start = if must_finish { Jobs::start_must_finish } else { Jobs::start };
            start(&mut gui.jobs, JobKey::Windows, "Installing Windows printers", || {
                JobOutput::Windows(WindowsOutcome { ok: true, quiet: true, ..Default::default() })
            })
            .unwrap();
            if running {
                // Hold the result back, as if the thread had not finished.
                while gui.jobs.rx.try_recv().is_ok() {}
            }
            gui.toast = None;
            let mut input = sized(900., 560.);
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.events.push(egui::ViewportEvent::Close);
            let mut frame = eframe::Frame::_new_kittest();
            let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut gui, ctx, &mut frame));
            let cancelled = output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .into_iter()
                .flatten()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose));
            assert_eq!(cancelled, must_finish && running);
            assert_eq!(gui.toast.is_some(), cancelled);
            gui.jobs.finished(&JobKey::Windows);
            assert_eq!(gui.jobs.blocks_closing(), None);
        }
    }

    #[test]
    fn dropping_the_jobs_waits_for_work_that_must_finish() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let done = std::sync::Arc::new(AtomicBool::new(false));
        let (release, wait) = channel::<()>();
        let mut jobs = Jobs::new(None, false);
        let flag = done.clone();
        jobs.start_must_finish(JobKey::Windows, "Installing", move || {
            let _ = wait.recv();
            std::thread::sleep(Duration::from_millis(50));
            flag.store(true, Ordering::SeqCst);
            JobOutput::Windows(WindowsOutcome::default())
        })
        .unwrap();
        release.send(()).unwrap();
        drop(jobs);
        assert!(done.load(Ordering::SeqCst));
    }

    fn sized(w: f32, h: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h))),
            ..Default::default()
        }
    }

    /// WCAG 2.2 relative luminance of an sRGB colour.
    fn luminance(c: Color32) -> f64 {
        let channel = |v: u8| {
            let s = v as f64 / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
    }

    /// WCAG 2.2 contrast ratio of two colours.
    fn contrast(a: Color32, b: Color32) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The scale in docs/ui-readability.md meets Fluent's minimum sizes,
    /// and all text has at least 4.5:1 contrast on the panel.
    #[test]
    fn the_type_scale_and_text_colours_meet_the_guidance() {
        let ctx = egui::Context::default();
        ctx.set_visuals(egui::Visuals::dark());
        apply_style(&ctx);
        let style = ctx.global_style();
        let size = |t: egui::TextStyle| style.text_styles.get(&t).map(|f| f.size).unwrap_or(0.0);
        assert!(size(egui::TextStyle::Small) >= 12.0, "Small {}", size(egui::TextStyle::Small));
        assert!(size(egui::TextStyle::Body) >= 14.0);
        assert!(size(egui::TextStyle::Button) >= 14.0);
        assert!(size(egui::TextStyle::Monospace) >= 12.0);
        assert!(size(egui::TextStyle::Heading) >= 20.0);
        let panel = style.visuals.panel_fill;
        assert_eq!(style.visuals.selection.bg_fill, SELECTION_FILL);
        assert_eq!(style.visuals.warn_fg_color, WARNING);
        assert_eq!(style.visuals.error_fg_color, ERROR);
        // The palette (docs/ui-readability.md), on the panel, on a text
        // field and on the selected list entry.
        for (name, colour) in [
            ("text", style.visuals.text_color()),
            ("weak text", style.visuals.weak_text_color()),
            ("accent", ACCENT),
            ("warning", WARNING),
            ("error", ERROR),
            ("success", SUCCESS),
        ] {
            for (on, bg) in [
                ("panel", panel),
                ("text field", style.visuals.text_edit_bg_color()),
                ("selection", SELECTION_FILL),
            ] {
                let ratio = contrast(colour, bg);
                assert!(ratio >= 4.5, "{name}: {ratio:.2}:1 on the {on}");
            }
        }
        // No bright yellow or yellow-green text: a warm colour is amber
        // (hue 25 to 45 degrees) or red, never 50 to 90.
        for (name, c) in [("accent", ACCENT), ("warning", WARNING), ("error", ERROR), ("success", SUCCESS)] {
            let hue = hue_degrees(c);
            assert!(!(48.0..=95.0).contains(&hue), "{name}: hue {hue:.0}");
        }
        assert!((25.0..=45.0).contains(&hue_degrees(WARNING)));
        // Windows' Text size: 100 to 225 percent, anything else is 100.
        assert_eq!(windows_text_size(None), 100);
        assert_eq!(windows_text_size(Some(150)), 150);
        assert_eq!(windows_text_size(Some(225)), 225);
        assert_eq!(windows_text_size(Some(99)), 100);
        assert_eq!(windows_text_size(Some(226)), 100);
        assert_eq!(windows_text_size(Some(0)), 100);
    }

    /// The hue of a colour in degrees (HSV).
    fn hue_degrees(c: Color32) -> f64 {
        let (r, g, b) = (c.r() as f64, c.g() as f64, c.b() as f64);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let d = max - min;
        if d == 0.0 {
            return 0.0;
        }
        let h = if max == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h * 60.0
    }

    /// As specified in docs/ui-readability.md, the text size file accepts
    /// only whole percentages from 50 to 300.
    #[test]
    fn the_remembered_text_size_is_parsed_strictly() {
        for (text, want) in [
            ("125", 125),
            ("50", 50),
            ("300", 300),
            ("  130\r\n", 130),
            ("100\n", 100),
        ] {
            assert_eq!(parse_text_size(text.as_bytes()), Ok(want), "{text:?}");
        }
        for text in ["abc", "49", "301", "", "12345", "1e2", "-100", "+100", "1 00", "5", "0100", "1.5", "\u{0661}\u{0660}\u{0660}"] {
            assert!(parse_text_size(text.as_bytes()).is_err(), "{text:?}");
        }
    }

    /// The text size rule: steps of 10, Ctrl+0 to the Windows value, and a
    /// Windows change applied on top, all within 50 to 300.
    #[test]
    fn the_text_size_rule() {
        assert_eq!(text_size_after_key(100, TextSizeKey::Larger, 100), 110);
        assert_eq!(text_size_after_key(100, TextSizeKey::Smaller, 100), 90);
        assert_eq!(text_size_after_key(300, TextSizeKey::Larger, 100), 300);
        assert_eq!(text_size_after_key(50, TextSizeKey::Smaller, 100), 50);
        assert_eq!(text_size_after_key(55, TextSizeKey::Smaller, 100), 50);
        assert_eq!(text_size_after_key(170, TextSizeKey::Windows, 125), 125);
        // Windows 100 -> 150: the user's 130 becomes 195.
        assert_eq!(text_size_after_windows_change(130, 100, 150), 195);
        // And back: 195 -> 130.
        assert_eq!(text_size_after_windows_change(195, 150, 100), 130);
        assert_eq!(text_size_after_windows_change(250, 100, 225), 300);
        assert_eq!(text_size_after_windows_change(60, 225, 100), 50);
        assert_eq!(text_size_after_windows_change(120, 0, 150), 120);
    }

    /// Save and load in a folder of its own; a bad or too long file is an
    /// error (the caller logs it and uses the Windows value), a missing
    /// one is None.
    #[test]
    fn the_text_size_is_remembered_in_its_own_file() {
        let dir = std::env::temp_dir().join(format!("wrongta-text-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_text_size(&dir), Ok(None));
        save_text_size(&dir, 130).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join(TEXT_SIZE_FILE)).unwrap(), "130\n");
        assert!(!dir.join(format!("{TEXT_SIZE_FILE}.tmp")).exists());
        assert_eq!(load_text_size(&dir), Ok(Some(130)));
        save_text_size(&dir, 90).unwrap();
        assert_eq!(load_text_size(&dir), Ok(Some(90)));
        for bad in ["abc", "49", "301", "", "12345", "1e2", "-100"] {
            std::fs::write(dir.join(TEXT_SIZE_FILE), bad).unwrap();
            assert!(load_text_size(&dir).is_err(), "{bad:?}");
        }
        std::fs::write(dir.join(TEXT_SIZE_FILE), "100                \n").unwrap();
        assert!(load_text_size(&dir).is_err(), "longer than 16 bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The top bar shows "Text size: N%"; its buttons and Ctrl+plus,
    /// Ctrl+minus, Ctrl+0 change it, the zoom follows and the value is
    /// remembered. A bad remembered value falls back to Windows' with one
    /// Activity log entry.
    #[test]
    fn the_text_size_control_changes_and_remembers_the_zoom() {
        let mut gui = demo_gui("text-size");
        let ctx = egui::Context::default();
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        let shown = |ctx: &egui::Context, gui: &mut RongtaGui, want: &str| {
            let mut out = ctx.run_ui(sized(1920.0, 1080.0), |ui| gui.draw(ui));
            out.textures_delta.clear();
            let text = format!("{:?}", out.shapes);
            assert!(text.contains(want), "{want} not drawn");
        };
        shown(&ctx, &mut gui, "Text size: 100%");
        gui.windows_text_size = Some(125);
        gui.text_size = Some(125);
        gui.text_size_key(TextSizeKey::Larger);
        assert_eq!(gui.text_size, Some(135));
        // egui takes a new zoom factor at the start of the next frame.
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
        assert!((ctx.zoom_factor() - 1.35).abs() < 1e-4, "{}", ctx.zoom_factor());
        assert_eq!(load_text_size(&gui.app.settings_dir), Ok(Some(135)));
        gui.text_size_key(TextSizeKey::Smaller);
        gui.text_size_key(TextSizeKey::Smaller);
        assert_eq!(gui.text_size, Some(115));
        // The keys, through egui's input.
        let key = |k: egui::Key| {
            let mut input = sized(1920.0, 1080.0);
            input.events.push(egui::Event::Key {
                key: k,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::COMMAND,
            });
            input
        };
        draw_once(&mut gui, &ctx, key(egui::Key::Plus));
        assert_eq!(gui.text_size, Some(125));
        draw_once(&mut gui, &ctx, key(egui::Key::Equals));
        assert_eq!(gui.text_size, Some(135));
        draw_once(&mut gui, &ctx, key(egui::Key::Minus));
        assert_eq!(gui.text_size, Some(125));
        gui.text_size = Some(170);
        draw_once(&mut gui, &ctx, key(egui::Key::Num0));
        assert_eq!(gui.text_size, Some(125), "Ctrl+0 is the Windows value");
        assert_eq!(load_text_size(&gui.app.settings_dir), Ok(Some(125)));
        shown(&ctx, &mut gui, "Text size: 125%");

        // A new start reads the remembered value; a bad one falls back to
        // Windows' and logs one error.
        let mut again = demo_gui("text-size-2");
        save_text_size(&again.app.settings_dir, 130).unwrap();
        again.follow_windows_text_size(&ctx);
        assert_eq!(again.text_size, Some(130));
        let mut bad = demo_gui("text-size-3");
        std::fs::create_dir_all(&bad.app.settings_dir).unwrap();
        std::fs::write(bad.app.settings_dir.join(TEXT_SIZE_FILE), "1e2").unwrap();
        let errors = |g: &RongtaGui| g.app.log.iter().filter(|e| e.kind == LogKind::Error).count();
        let before = errors(&bad);
        bad.follow_windows_text_size(&ctx);
        assert_eq!(bad.text_size, Some(windows_text_size(read_text_scale_percent())));
        assert_eq!(errors(&bad), before + 1);
        // A Windows change applies on top, saved, with one log line.
        bad.windows_text_size = Some(bad.text_size.unwrap() * 2);
        bad.text_scale_read = None;
        let w = windows_text_size(read_text_scale_percent());
        bad.text_size = Some(w);
        bad.follow_windows_text_size(&ctx);
        assert_eq!(bad.text_size, Some(text_size_after_windows_change(w, w * 2, w)));
        assert_eq!(load_text_size(&bad.app.settings_dir), bad.text_size.map(Some).ok_or(String::new()));
        for g in [gui, again, bad] {
            let _ = std::fs::remove_dir_all(&g.app.settings_dir);
        }
    }

    #[test]
    fn settings_not_supported_on_the_rp332_are_shown_disabled() {
        let mut gui = demo_gui("disabled");
        gui.tab = Tab::Settings;
        gui.settings_queue_tab = false;
        let ctx = egui::Context::default();
        let mut unsupported = 0;
        for section in Section::ALL {
            gui.settings_section = section;
            draw_once(&mut gui, &ctx, sized(1920.0, 1080.0));
            for (id, enabled) in &gui.settings_rows {
                let def = rongta_settings::def(id).unwrap();
                let supported = !matches!(def.apply, rongta_settings::Apply::Unsupported);
                assert_eq!(*enabled, supported, "{id}");
                if !supported {
                    unsupported += 1;
                    // The reason is shown next to it: the "not supported on the
                    // RP332" tag (setting_tags, shown in parentheses after the name of every setting that
                    // is not an end-of-job action) and its own help text.
                    assert!(!def.action, "{id}: the tag would not be drawn");
                    assert!(!def.help.trim().is_empty(), "{id}: no help text");
                }
            }
        }
        assert!(unsupported > 0);
    }

    /// Every save button is visible and matches the size and spacing of the
    /// other buttons in its row. Only its fill and bold label identify it
    /// as a primary action.
    #[test]
    fn the_save_buttons_are_primary_same_size_and_evenly_spaced() {
        let mut gui = demo_gui("savebuttons");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        gui.tab = Tab::Settings;
        let ctx = egui::Context::default();
        for (w, h) in [(1180.0, 760.0), (1920.0, 1080.0), (900.0, 560.0)] {
            for queue_tab in [false, true] {
                gui.settings_queue_tab = queue_tab;
                // The second frame knows the button's own width.
                draw_once(&mut gui, &ctx, sized(w, h));
                draw_once(&mut gui, &ctx, sized(w, h));
                let label = if queue_tab { "Save for me" } else { "Save" };
                let what = format!("{label} at {w}x{h}");
                let b = gui
                    .save_buttons
                    .iter()
                    .find(|b| b.label == label)
                    .unwrap_or_else(|| panic!("{what}: not drawn"))
                    .clone();
                assert_ne!(b.fill, b.plain_fill, "{what}: not a primary style");
                assert!(contrast(Color32::WHITE, b.fill) >= 4.5, "{what}: label contrast");
                assert!(b.rect.max.x <= w + 0.5 && b.rect.max.y <= h + 0.5, "{what}: {b:?}");
                let centre = b.rect.center().y;
                let same_row = centre >= b.others.min.y && centre <= b.others.max.y;
                // A normal button's height, as the other buttons of its row.
                let normal = ctx.global_style().spacing.interact_size.y;
                assert!(
                    (b.rect.height() - normal).abs() <= 0.5,
                    "{what}: height {} against {normal}",
                    b.rect.height()
                );
                if same_row {
                    assert!((b.rect.height() - b.others.height()).abs() <= 0.5, "{what}: {b:?}");
                    // The same spacing as between the other buttons.
                    let gap = b.rect.min.x - b.others.max.x;
                    assert!((gap - b.spacing).abs() <= 0.5, "{what}: gap {gap}, spacing {}", b.spacing);
                } else {
                    // Only the queue tab's row may wrap, and only at the
                    // smallest window.
                    assert!(queue_tab && w < 1000.0, "{what}: not in its row {b:?}");
                }
            }
        }
    }

    /// The colour identifies the warning, so the text has no leading "!".
    #[test]
    fn a_warning_has_no_sign_in_front() {
        assert_eq!(warning_text("Warning", "not sent"), "Warning: not sent");
        assert_eq!(warning_text("unknown", ""), "unknown");
        let style = egui::Style::default();
        let mut printer = on_usb_ports(&mut demo_gui("nosign"))[0].clone();
        printer.serial_conflict = true;
        let job = printer_label(&style, &printer, &[]);
        let last = job.text.lines().last().unwrap_or_default().to_string();
        assert_eq!(last, SERIAL_CONFLICT_LINE);
        assert!(!job.text.contains('!'), "{:?}", job.text);
    }

    /// A thin, dim vertical line separates "Printers" from "Total count: N".
    #[test]
    fn the_printers_heading_has_a_dim_line_before_the_count() {
        let mut gui = demo_gui("heading");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(Vec::new())));
        let ctx = egui::Context::default();
        for (w, h) in [(1920.0, 1080.0), (1031.0, 1365.0)] {
            draw_once(&mut gui, &ctx, sized(w, h));
            let [title, line, count] = gui.printers_heading.expect("heading drawn");
            assert!(line.min.x >= title.max.x && count.min.x >= line.max.x, "{title:?} {line:?} {count:?}");
            assert!(line.width() >= HEADING_LINE_SPACE - 0.5, "room around the line {line:?}");
            assert!((line.center().y - title.center().y).abs() <= 2.0, "line beside the heading");
            let v = ctx.global_style().visuals.clone();
            let dim = v.widgets.noninteractive.bg_stroke.color;
            let bg = v.panel_fill;
            assert!(dim != Color32::TRANSPARENT && contrast(dim, bg) > 1.2, "line visible");
            assert!(contrast(dim, bg) < contrast(v.text_color(), bg), "line dimmer than the text");
        }
    }

    /// One decoded texture of the software renderer below.
    struct Tex {
        w: usize,
        h: usize,
        px: Vec<Color32>,
    }

    /// Keep the textures egui sends (the font atlas and its updates).
    #[allow(unreachable_patterns)]
    fn absorb(textures: &mut HashMap<egui::TextureId, Tex>, delta: &egui::TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas {
                let img = match &d.image {
                    egui::ImageData::Color(img) => img.clone(),
                    _ => continue,
                };
                let (w, h) = (img.width(), img.height());
                match d.pos {
                    None => {
                        textures.insert(*id, Tex { w, h, px: img.pixels().to_vec() });
                    }
                    Some([x0, y0]) => {
                        let Some(t) = textures.get_mut(id) else { continue };
                        for y in 0..h {
                            for x in 0..w {
                                if x0 + x < t.w && y0 + y < t.h {
                                    t.px[(y0 + y) * t.w + x0 + x] = img.pixels()[y * w + x];
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Paint egui's own meshes into a PNG: a software stand-in for the GPU
    /// renderer (no multisampling), for the screenshots of the report.
    fn save_png(
        ctx: &egui::Context,
        shapes: Vec<egui::epaint::ClippedShape>,
        ppp: f32,
        size: [usize; 2],
        textures: &HashMap<egui::TextureId, Tex>,
        path: &std::path::Path,
    ) {
        let [cw, ch] = size;
        let mut buf = vec![[0f32; 4]; cw * ch];
        for cp in ctx.tessellate(shapes, ppp) {
            let egui::epaint::Primitive::Mesh(mesh) = cp.primitive else { continue };
            let Some(tex) = textures.get(&mesh.texture_id) else { continue };
            let clip = cp.clip_rect;
            let (cx0, cy0) = ((clip.min.x * ppp).max(0.0), (clip.min.y * ppp).max(0.0));
            let (cx1, cy1) = ((clip.max.x * ppp).min(cw as f32), (clip.max.y * ppp).min(ch as f32));
            for tri in mesh.indices.chunks_exact(3) {
                let v = [tri[0], tri[1], tri[2]].map(|i| &mesh.vertices[i as usize]);
                let p = v.map(|v| (v.pos.x * ppp, v.pos.y * ppp));
                let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
                if area.abs() < 1e-6 {
                    continue;
                }
                let lo = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::INFINITY, f32::min);
                let hi = |f: fn(&(f32, f32)) -> f32| p.iter().map(f).fold(f32::NEG_INFINITY, f32::max);
                let x0 = lo(|q| q.0).floor().max(cx0) as usize;
                let x1 = hi(|q| q.0).ceil().min(cx1) as usize;
                let y0 = lo(|q| q.1).floor().max(cy0) as usize;
                let y1 = hi(|q| q.1).ceil().min(cy1) as usize;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let w0 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) / area;
                        let w1 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let u = w0 * v[0].uv.x + w1 * v[1].uv.x + w2 * v[2].uv.x;
                        let t = w0 * v[0].uv.y + w1 * v[1].uv.y + w2 * v[2].uv.y;
                        let tx = ((u * tex.w as f32) as usize).min(tex.w - 1);
                        let ty = ((t * tex.h as f32) as usize).min(tex.h - 1);
                        let texel = tex.px[ty * tex.w + tx].to_array();
                        let c = [v[0].color.to_array(), v[1].color.to_array(), v[2].color.to_array()];
                        let src: [f32; 4] = std::array::from_fn(|k| {
                            let vc = (w0 * c[0][k] as f32 + w1 * c[1][k] as f32 + w2 * c[2][k] as f32) / 255.0;
                            vc * texel[k] as f32 / 255.0
                        });
                        let d = &mut buf[y * cw + x];
                        for k in 0..4 {
                            d[k] = src[k] + d[k] * (1.0 - src[3]);
                        }
                    }
                }
            }
        }
        let bytes: Vec<u8> = buf
            .iter()
            .flat_map(|d| [d[0], d[1], d[2], 1.0].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8))
            .collect();
        image::RgbaImage::from_raw(cw as u32, ch as u32, bytes)
            .unwrap()
            .save(path)
            .unwrap();
    }

    /// One frame at w x h points, keeping egui's textures.
    fn frame(
        ctx: &egui::Context,
        gui: &mut RongtaGui,
        w: f32,
        h: f32,
        textures: &mut HashMap<egui::TextureId, Tex>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(sized(w, h), |ui| gui.draw(ui));
        absorb(textures, &output.textures_delta);
        output.textures_delta.clear();
        output
    }

    /// The headless self-check at 1920x1080, 3440x1440 and 1920x1080 at 150
    /// percent: every page renders and the settings use the width. With
    /// WRONGTA_SHOTS set (CI), screenshots of the main pages go there.
    #[test]
    fn every_page_renders_at_large_sizes_and_at_150_percent() {
        let shots = std::env::var_os("WRONGTA_SHOTS").map(std::path::PathBuf::from);
        if let Some(dir) = &shots {
            std::fs::create_dir_all(dir).unwrap();
        }
        for (name, w, h, zoom) in [
            ("1920x1080", 1920.0, 1080.0, 1.0),
            ("3440x1440", 3440.0, 1440.0, 1.0),
            ("1920x1080-150pct", 1280.0, 720.0, 1.5),
            ("1031x1365", 1031.0, 1365.0, 1.0),
            ("1077x1340", 1077.0, 1340.0, 1.0),
        ] {
            let mut gui = demo_gui(&format!("shots-{name}"));
            let printers = on_usb_ports(&mut gui);
            let queues = vec![
                rongta_queue("BackCounter", "USB001"),
                rongta_queue("ReceiptPrinter_2", "USB003"),
            ];
            gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
            let printer = gui.app.printers[0].clone();
            gui.finish_queue_job(queue_read(&printer, &queues));
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut confirmation = Some(gui.prepare_logo_check().unwrap());
            let mut textures: HashMap<egui::TextureId, Tex> = HashMap::new();
            for tab in Tab::ALL {
                gui.tab = tab;
                for section in Section::ALL {
                    gui.settings_section = section;
                    if tab == Tab::Settings && section == Section::Logo {
                        gui.pending_logo = confirmation.take();
                    }
                    gui.settings_queue_tab = false;
                    let _ = frame(&ctx, &mut gui, w, h, &mut textures);
                    if tab == Tab::Settings {
                        let (left, stacked) = gui.settings_columns.unwrap();
                        assert!(!stacked, "{name}: stacked");
                        assert!(left >= 400.0 && left <= HELP_MAX + 0.5, "{name}: help column {left}");
                    }
                }
            }
            // The Activity log with one entry of each kind (the colours).
            gui.app.log.push(LogEntry::error("Example error: the printer did not answer"));
            gui.app.log.push(LogEntry::success("Example success"));
            gui.app.log.push(LogEntry::sent("1B 40"));
            gui.app.log.push(LogEntry::received("12"));
            let pages = [
                ("settings-base", Tab::Settings, false, Section::Base, 0),
                ("settings-paper", Tab::Settings, false, Section::Paper, 0),
                ("dashboard", Tab::Dashboard, false, Section::Base, 0),
                ("windows-queue-settings", Tab::Settings, true, Section::Base, 0),
                ("activity", Tab::Log, false, Section::Base, 0),
                ("tools", Tab::Tools, false, Section::Base, 0),
                ("status", Tab::Status, false, Section::Base, 0),
                ("windows-printers", Tab::Windows, false, Section::Base, 0),
                ("settings-heat", Tab::Settings, false, Section::Heat, 0),
                // A printer with a duplicate serial number selected: its
                // amber warning line on the selection fill.
                ("dashboard-duplicate-serial", Tab::Dashboard, false, Section::Base, 1),
            ];
            // The test checks the button bar on every Settings tab.
            let mut pages: Vec<(String, Tab, bool, Section, usize)> = pages
                .into_iter()
                .map(|(page, tab, queue_tab, section, selected)| (page.to_string(), tab, queue_tab, section, selected))
                .collect();
            for (section, part) in settings_tabs() {
                let page = format!("settings-{}", tab_key(section, part));
                if !pages.iter().any(|p| p.0 == page) {
                    pages.push((page, Tab::Settings, false, section, 0));
                }
            }
            for (page, tab, queue_tab, section, selected) in pages {
                if gui.app.selected != Some(selected) {
                    gui.request_select(selected);
                }
                gui.tab = tab;
                gui.settings_queue_tab = queue_tab;
                gui.settings_section = section;
                gui.settings_part = if page.ends_with("-serial") {
                    Part::Serial
                } else if page.ends_with("-network") {
                    Part::Network
                } else {
                    Part::All
                };
                let _ = frame(&ctx, &mut gui, w, h, &mut textures);
                let output = frame(&ctx, &mut gui, w, h, &mut textures);
                if let Some(dir) = &shots {
                    let size = [(w * zoom).round() as usize, (h * zoom).round() as usize];
                    let ppp = output.pixels_per_point;
                    let path = dir.join(format!("{name}-{page}.png"));
                    save_png(&ctx, output.shapes, ppp, size, &textures, &path);
                }
            }
            // The Windows queue settings tab right after a save for every
            // user: the outcome shows once, in the status line, no toast.
            if gui.app.selected != Some(0) {
                gui.request_select(0);
            }
            gui.tab = Tab::Settings;
            gui.settings_queue_tab = true;
            gui.toast = None;
            gui.finish_queue_job(queue_read(&printer, &queues));
            let mut saved = queue_read(&printer, &queues);
            saved.saved = Some("BackCounter".into());
            saved.message = Some((
                "Saved the settings of BackCounter for every user (read back from the queue's default)".into(),
                true,
            ));
            gui.finish_queue_job(saved);
            assert!(gui.toast.is_none(), "{name}: a toast repeats the save");
            let _ = frame(&ctx, &mut gui, w, h, &mut textures);
            let output = frame(&ctx, &mut gui, w, h, &mut textures);
            assert!(gui.toast.is_none(), "{name}: a toast repeats the save");
            if let Some(dir) = &shots {
                let size = [(w * zoom).round() as usize, (h * zoom).round() as usize];
                let path = dir.join(format!("{name}-windows-queue-settings-saved.png"));
                save_png(&ctx, output.shapes, output.pixels_per_point, size, &textures, &path);
            }
        }
    }

    fn rongta_queue(name: &str, port: &str) -> QueueInfo {
        QueueInfo {
            name: name.into(),
            ports: port.into(),
            rongta: true,
        }
    }

    /// The demo printers use Windows USB ports to model two RP332s.
    fn on_usb_ports(gui: &mut RongtaGui) -> Vec<UsbPrinter> {
        let mut printers = gui.app.printers.clone();
        for (p, port) in printers.iter_mut().zip(["USB001", "USB003", "USB004"]) {
            p.usb_port = Some(port.into());
        }
        printers
    }

    #[test]
    fn the_program_calls_itself_wrongta() {
        assert_eq!(APP_TITLE, "Wrongta Printer Tool");
        assert!(!APP_TITLE.contains("Rongta"));
    }

    #[test]
    fn the_dashboard_shows_current_settings_as_a_table() {
        let mut gui = demo_gui("dashtable");
        // The same settings as before: every section setting that is not a
        // queue setting, each once.
        let mut shown = 0;
        for section in Section::ALL {
            let rows = setting_rows(&gui.app, section);
            let before: Vec<&str> = gui
                .app
                .settings_by_section(section)
                .into_iter()
                .filter(|(id, _, _)| !rongta_settings::in_queue(id))
                .map(|(_, label, _)| label)
                .collect();
            assert_eq!(rows.iter().map(|r| r.name).collect::<Vec<_>>(), before);
            shown += rows.len();
        }
        assert!(shown > 0);
        // A number with a unit: the value and the unit in their own columns,
        // together the text the Dashboard showed before.
        let label = rongta_settings::def("black_mark_length").expect("def").label;
        let row = setting_rows(&gui.app, Section::BlackMark)
            .into_iter()
            .find(|r| r.name == label)
            .expect("black mark length row");
        assert_eq!(row.unit, "mm");
        assert_eq!(
            format!("{} {}", row.value, row.unit),
            gui.app.settings.display("black_mark_length")
        );
        // It draws.
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| gui.draw(ui));
        output.textures_delta.clear();
    }

    #[test]
    fn import_logs_skipped_settings_and_reports_the_count() {
        let mut gui = demo_gui("import");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        let path = gui.app.settings_dir.join("import.ini");
        std::fs::write(&path, "[base]\ndensity=3\nfont=1\n[paper]\nline_spacing=30\n").unwrap();
        gui.ini_path = path.display().to_string();
        let start = gui.app.log.len();
        gui.pending_group = Some(rongta_settings::ConfigGroup::Ethernet);
        gui.import_ini();
        assert_eq!(gui.pending_group, None);
        assert_eq!(gui.app.settings.get_u32("density"), 3);
        assert!(gui.app.dirty);
        let entries = &gui.app.log[start..];
        assert!(entries[0].message.contains("font"));
        assert!(entries[1].message.contains("line_spacing"));
        let toast = gui.toast.as_ref().unwrap();
        assert!(toast.ok);
        assert!(toast.message.contains("skipped 2 settings managed by the Windows queue"));
    }

    #[test]
    fn save_writes_only_this_programs_own_settings() {
        let mut gui = demo_gui("ownsave");
        let port = gui.app.printers[0].port_name.clone();
        gui.app.set_setting("density", SettingValue::Number(7)).unwrap();
        gui.app.dirty = true;
        assert!(gui.save_settings());
        // The saved settings are this program's INI file. The legacy Ports
        // store is neither written nor mentioned.
        assert!(gui.app.settings_path(&port).is_file());
        let toast = gui.toast.as_ref().expect("a toast");
        assert!(toast.ok);
        assert_eq!(toast.message, "Settings saved");
        assert!(!gui.app.log.iter().any(|e| e.message.contains("Windows printer setting")));
        // Selecting the printer again loads the same values from the INI.
        gui.select_printer(1);
        gui.select_printer(0);
        assert_eq!(gui.app.settings.get("density"), Some(&SettingValue::Number(7)));
    }

    #[test]
    fn the_list_names_each_printer_by_its_windows_queue_after_a_rename() {
        let mut gui = demo_gui("rename");
        let printers = on_usb_ports(&mut gui);
        let before = vec![
            rongta_queue("Rongta 80Series2 (ID-gd100000000000001)", "USB001"),
            rongta_queue("Rongta 80Series2 (ID-gd1000000000a0002)", "USB003"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers.clone()), Ok(before)));
        assert_eq!(gui.printer_name(&gui.app.printers[0]), "Rongta 80Series2 (ID-gd100000000000001)");
        let selected = gui.app.selected;
        // Renamed in Windows: Refresh shows the new names, matched by port,
        // and keeps the printer chosen.
        let after = vec![
            rongta_queue("ReceiptPrinter_2", "USB003"),
            rongta_queue("BackCounter", "USB001"),
        ];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers.clone()), Ok(after)));
        assert_eq!(gui.app.selected, selected);
        let names: Vec<String> = gui.app.printers.iter().map(|p| gui.printer_name(p)).collect();
        assert_eq!(names[0], "BackCounter");
        assert_eq!(names[1], "ReceiptPrinter_2");
        assert_eq!(gui.queues_of(&gui.app.printers[2]), Vec::<String>::new());
        let first = &gui.app.printers[0];
        let label = label_text(first, &gui.queues_of(first));
        assert!(label.starts_with("BackCounter\nUSB001  serial "), "{label}");
        assert!(!label.contains("RongtaUSB PORT"), "{label}");
        assert_eq!(port_line(first, &gui.queues_of(first)), "USB001  BackCounter");
        // The queue tab of the second printer shows its queue by its new name.
        assert_eq!(
            queue_of_printer(gui.windows_queues.as_ref().unwrap(), &gui.app.printers[1]).0.as_deref(),
            Some("ReceiptPrinter_2")
        );
        // The queue removed in Windows: Refresh drops it from the list.
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers), Ok(vec![rongta_queue("ReceiptPrinter_2", "USB003")])),
        );
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        assert!(label_text(&gui.app.printers[0], &[]).starts_with("No Windows print queue\n"));
    }

    #[test]
    fn refresh_reads_the_queues_again_and_a_failed_read_names_none() {
        let mut gui = demo_gui("requeue");
        let printers = on_usb_ports(&mut gui);
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(vec![rongta_queue("Old", "USB001")])),
        );
        assert_eq!(gui.queues_of(&gui.app.printers[0]), ["Old"]);
        // A failed queue read does not keep the old names, and the printers
        // are still listed.
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Err("spooler stopped".into())),
        );
        assert_eq!(gui.app.printers.len(), printers.len());
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        assert!(gui.app.log.iter().any(|e| e.message.contains("spooler stopped")));
        // The Refresh job reads both lists (the demo has no queues).
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.windows_queues, Ok(Vec::new()));
        // A list read by the queue panel updates the names too. The demo
        // Refresh above listed printers without a Windows USB port, so list
        // the ones on USB001/USB003 again first (no queues yet).
        gui.finish_job(
            "Refresh",
            JobOutput::Enumerated(Ok(printers.clone()), Ok(Vec::new())),
        );
        assert!(gui.queues_of(&gui.app.printers[0]).is_empty());
        let port = gui.app.selected_printer().unwrap().port_name.clone();
        gui.finish_queue_job(QueueOutcome {
            port,
            queue: None,
            others: Vec::new(),
            queues: Some(vec![rongta_queue("New", "USB001")]),
            saved: None,
            view: None,
            message: None,
            written: Vec::new(),
        });
        assert_eq!(gui.queues_of(&gui.app.printers[0]), ["New"]);
    }

    #[test]
    fn demo_status_answers_are_valid() {
        let mut conn = DemoConnection {
            path: String::new(),
        };
        for request in 1..=4u8 {
            let answer = conn.query(&[0x10, 0x04, request], Duration::ZERO).unwrap();
            assert_eq!(answer.len(), 1);
            assert!(is_status_byte(answer[0]), "request {request}");
        }
    }

    #[test]
    fn status_query_runs_as_a_job_and_stores_the_report() {
        let mut gui = demo_gui("status");
        gui.select_printer(0);
        gui.start_device_op("Query status", DeviceOp::QueryStatus);
        gui.poll_jobs();
        assert!(gui.jobs.is_idle());
        let report = gui.app.status.expect("status");
        assert!(report.printer.online);
        assert!(report.paper.near_end);
        assert!(gui.app.last_error.is_none());
    }

    #[test]
    fn failed_operations_reach_the_activity_log() {
        let mut gui = demo_gui("errors");
        gui.select_printer(0);
        gui.start_device_op(
            "Print logo",
            DeviceOp::Logo {
                path: "/nonexistent/logo.png".into(),
                paper_width_mm: 80,
            },
        );
        gui.poll_jobs();
        let last = gui.app.log.last().expect("log entry");
        assert_eq!(last.kind, LogKind::Error);
        assert!(last.message.starts_with("Print logo failed"));
        // Shown once: in the banner, with no toast repeating it.
        assert!(gui.app.last_error.as_deref().is_some_and(|e| e.starts_with("Print logo failed")));
        assert!(gui.toast.is_none());
    }

    /// Windows queue settings saves report their outcome once in the status
    /// line. Settings saves and device operations also report each outcome
    /// in one place, including failures.
    #[test]
    fn each_outcome_is_shown_in_one_place_only() {
        let mut gui = demo_gui("once");
        let printers = on_usb_ports(&mut gui);
        let queues = vec![rongta_queue("BackCounter", "USB001")];
        gui.finish_job("Refresh", JobOutput::Enumerated(Ok(printers), Ok(queues.clone())));
        gui.select_printer(0);
        let printer = gui.app.printers[0].clone();
        gui.finish_queue_job(queue_read(&printer, &queues));
        for (text, ok) in [
            ("Saved the settings of BackCounter for every user (read back from the queue's default)", true),
            ("Saving the settings of BackCounter failed: access denied", false),
        ] {
            gui.toast = None;
            gui.app.last_error = None;
            let logged = gui.app.log.len();
            let mut saved = queue_read(&printer, &queues);
            saved.saved = Some("BackCounter".into());
            saved.message = Some((text.to_string(), ok));
            gui.finish_queue_job(saved);
            assert_eq!(gui.queue_panel.status, Some((text.to_string(), ok)));
            assert!(gui.toast.is_none(), "no toast repeats the status line: {text}");
            assert!(gui.app.last_error.is_none(), "no banner repeats the status line: {text}");
            assert_eq!(gui.app.log.len(), logged + 1);
            assert_eq!(gui.app.log.last().map(|e| e.message.as_str()), Some(text));
            assert_eq!(gui.app.log.last().map(|e| e.kind == LogKind::Error), Some(!ok));
        }
        // A save whose queue is no longer the one shown: the status line is
        // not there, so the outcome goes to one other place.
        gui.queue_panel.status = None;
        gui.toast = None;
        let mut elsewhere = queue_read(&printer, &queues);
        elsewhere.port = "USB999".into();
        elsewhere.saved = Some("BackCounter".into());
        elsewhere.message = Some(("Saved the settings of BackCounter".into(), true));
        gui.finish_queue_job(elsewhere);
        assert!(gui.queue_panel.status.is_none());
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        assert!(gui.app.last_error.is_none());
        // A device operation that fails: banner only.
        gui.toast = None;
        gui.app.last_error = None;
        gui.report_error("Send now failed: timeout");
        assert!(gui.app.last_error.is_some());
        assert!(gui.toast.is_none());
        // A success: toast only.
        gui.report_success("The printer received the profile's mode settings.");
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        assert_eq!(gui.app.last_error.as_deref(), Some("Send now failed: timeout"));
    }

    fn logo_gui(tag: &str) -> (RongtaGui, String, PathBuf) {
        let mut gui = demo_gui(tag);
        gui.tab = Tab::Settings;
        gui.settings_section = Section::Logo;
        gui.select_printer(0);
        let port = gui.app.printers[0].port_name.clone();
        let path = gui.app.settings_dir.join("sample.png");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        image::GrayImage::new(1, 1).save(&path).unwrap();
        gui.read_logos(port.clone(), vec![path.clone()]);
        gui.poll_jobs();
        (gui, port, path)
    }

    fn arm_logo(gui: &mut RongtaGui, action: LogoAction) {
        let printer = gui.app.selected_printer().unwrap().clone();
        let list = gui.logo_drafts[&printer.port_name].list.clone();
        gui.pending_logo = Some(LogoConfirmation {
            printer,
            action,
            list,
        });
    }

    fn logo_text(gui: &mut RongtaGui, ctx: &egui::Context) -> String {
        let mut output = ctx.run_ui(sized(1200., 1000.), |ui| gui.stored_logos_ui(ui));
        output.textures_delta.clear();
        output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text()),
            _ => None,
        }).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn an_elevated_gui_leaves_the_logo_copies_alone() {
        let (mut gui, port, _) = logo_gui("elevated_logos");
        let list = gui.logo_drafts[&port].list.clone();
        stored_logos::save(&gui.app.settings_dir, &port, &list).unwrap();
        // Opening the store would delete this leftover of an interrupted save.
        let saved = std::fs::read_dir(gui.app.settings_dir.join("logos"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.is_dir())
            .unwrap();
        let staging = PathBuf::from(format!("{}._new", saved.display()));
        std::fs::create_dir(&staging).unwrap();
        let folders = || {
            let mut names: Vec<_> = std::fs::read_dir(staging.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            names.sort();
            names
        };
        let before = folders();
        gui.logos_blocked = true;
        gui.logo_drafts.clear();
        let text = logo_text(&mut gui, &egui::Context::default());
        assert!(text.contains("running as administrator"), "{text}");
        assert!(!text.contains("Upload to printer"), "{text}");
        assert!(gui.logo_drafts.is_empty() && gui.jobs.is_idle());

        gui.logo_drafts.insert(port.clone(), LogoDraft { list, ..Default::default() });
        for action in [LogoAction::Upload, LogoAction::Clear] {
            arm_logo(&mut gui, action);
            gui.confirm_logos();
            assert!(gui.jobs.is_idle() && gui.logo_drafts[&port].writing.is_none());
        }
        assert_eq!(folders(), before);
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn closing_in_the_confirmation_frame_prevents_a_logo_write() {
        let (mut gui, port, _) = logo_gui("close_confirm");
        let ctx = egui::Context::default();
        arm_logo(&mut gui, LogoAction::Upload);
        let mut output = ctx.run_ui(sized(1200., 1000.), |ui| gui.stored_logos_ui(ui));
        output.textures_delta.clear();
        let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Confirm" => {
                Some(text.pos + text.galley.size() * 0.5)
            }
            _ => None,
        }).unwrap();

        for closing in [true, false] {
            for pressed in [true, false] {
                let mut input = sized(1200., 1000.);
                input.events.push(egui::Event::PointerMoved(pos));
                input.events.push(egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
                if closing && !pressed {
                    let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                    viewport.events.push(egui::ViewportEvent::Close);
                }
                let mut output = ctx.run_ui(input, |ui| gui.stored_logos_ui(ui));
                output.textures_delta.clear();
            }
            assert_eq!(gui.jobs.is_idle(), closing);
            assert_eq!(gui.logo_drafts[&port].writing.is_none(), closing);
        }
        gui.poll_jobs();
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn closing_waits_for_logo_writes_on_any_printer() {
        let (mut gui, port, _) = logo_gui("close_logos");
        let key = JobKey::device(&gui.app.printers[0]);
        gui.select_printer(1);
        gui.tab = Tab::Dashboard;
        let ctx = egui::Context::default();
        for action in [Some(LogoAction::Upload), Some(LogoAction::Clear), None] {
            gui.logo_drafts.get_mut(&port).unwrap().writing = action.map(|a| (key.clone(), a));
            gui.toast = None;
            let mut input = sized(900., 560.);
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.minimized = Some(true);
            viewport.events.push(egui::ViewportEvent::Close);
            let mut frame = eframe::Frame::_new_kittest();
            let output = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut gui, ctx, &mut frame));
            let cancelled = output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .into_iter()
                .flatten()
                .any(|cmd| matches!(cmd, egui::ViewportCommand::CancelClose));
            assert_eq!(cancelled, action.is_some());
            assert_eq!(gui.toast.as_ref().map(|t| t.message.as_str()), action.map(|_|
                "Wrongta is still sending logos to the printer. Close the window when the operation has finished."
            ));
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn saved_logos_and_confirmations_explain_their_limits() {
        let (mut gui, port, _) = logo_gui("logo_messages");
        let ctx = egui::Context::default();
        gui.logo_drafts.get_mut(&port).unwrap().dirty = false;
        let mut previous = None;
        for action in [LogoAction::Upload, LogoAction::Clear] {
            arm_logo(&mut gui, action);
            let text = logo_text(&mut gui, &ctx);
            let id = gui.logo_drafts[&port].previews[0].tiles[0].id();
            assert_eq!(*previous.get_or_insert(id), id);
            assert!(text.contains("This list was saved after an earlier upload. The printer may hold other logos if a later upload or clear did not finish, or if another program changed them."));
            assert!(text.contains("Keep the printer switched on and Wrongta open until the operation finishes."));
            assert_eq!(text.contains("Clearing also empties this list and deletes the copies saved on this PC."), action == LogoAction::Clear);
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn unanswered_logo_commands_identify_the_printer_and_leave_its_contents_unknown() {
        let (mut gui, port, _) = logo_gui("unanswered_logos");
        let printer = gui.app.printers[0].clone();
        let name = gui.printer_name(&printer);
        let ctx = egui::Context::default();
        for (change, message) in [
            (LogoChange::Upload(gui.logo_drafts[&port].list.clone()), "The logo upload was not confirmed."),
            (LogoChange::Clear, "The clear command was not confirmed."),
        ] {
            gui.select_printer(1);
            gui.logo_drafts.get_mut(&port).unwrap().uncertain = false;
            gui.finish_logos(printer.clone(), LogoAttempt {
                change,
                failure: Some(StoredLogoError::Unconfirmed("The printer did not answer.".into())),
            }, None);
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains(&name));
            assert!(error.ends_with(&format!("{message} The printer did not answer.")));
            gui.select_printer(0);
            assert!(gui.logo_drafts[&port].dirty && gui.logo_drafts[&port].uncertain);
            let text = logo_text(&mut gui, &ctx);
            assert!(text.contains("A previous logo operation did not finish or was not confirmed, so the printer's contents are unknown."));
            assert!(!text.contains("These changes have not been uploaded yet."));
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn reading_again_recovers_the_saved_list_and_protects_edits() {
        let (mut gui, port, path) = logo_gui("retry_logos");
        let dir = gui.app.settings_dir.clone();
        let blocked = dir.join("logos");
        let saved = gui.logo_drafts[&port].list.clone();
        let ctx = egui::Context::default();
        for dirty in [false, true] {
            gui.logo_drafts.clear();
            std::fs::write(&blocked, b"blocked").unwrap();
            gui.read_logos(port.clone(), Vec::new());
            gui.poll_jobs();
            std::fs::remove_file(&blocked).unwrap();
            stored_logos::save(&dir, &port, &saved).unwrap();
            if dirty {
                gui.read_logos(port.clone(), vec![path.clone(), path.clone()]);
                gui.poll_jobs();
            }
            let text = logo_text(&mut gui, &ctx);
            assert!(text.contains("Read again"));
            assert_eq!(text.contains("it would discard your changes"), dirty);
            gui.read_logos(port.clone(), Vec::new());
            gui.poll_jobs();
            let draft = &gui.logo_drafts[&port];
            assert_eq!(draft.load_error.is_some(), dirty);
            assert_eq!(draft.list.entries().len(), if dirty { 2 } else { 1 });
            if dirty {
                let draft = gui.logo_drafts.get_mut(&port).unwrap();
                draft.list.remove(1);
                assert!(!draft.can_retry_load());
                draft.list.remove(0);
                assert!(draft.can_retry_load());
                assert!(!logo_text(&mut gui, &ctx).contains("it would discard your changes"));
                gui.read_logos(port.clone(), Vec::new());
                gui.poll_jobs();
                let draft = &gui.logo_drafts[&port];
                assert!(draft.load_error.is_none());
                assert!(!draft.dirty);
                assert_eq!(draft.list, stored_logos::load(&dir, &port).unwrap());
            }
            std::fs::remove_dir_all(&blocked).unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn logo_preview_and_device_writes_include_the_same_padding() {
        let (mut gui, port, path) = logo_gui("logo_bytes");
        image::GrayImage::new(2, 3).save(&path).unwrap();
        gui.read_logos(port.clone(), vec![path]);
        gui.poll_jobs();
        let list = gui.logo_drafts[&port].list.clone();
        let image = preview_image(&list.entries()[0]);
        assert_eq!(image.resolution(), [8, 8]);
        assert_eq!(image.pixels()[0], Color32::BLACK);
        assert!(image.pixels()[1..].iter().all(|p| *p == Color32::WHITE));
        let second = preview_image(&list.entries()[1]);
        for (i, pixel) in second.pixels().iter().enumerate() {
            let black = i / 8 < 3 && i % 8 < 2;
            assert_eq!(*pixel, if black { Color32::BLACK } else { Color32::WHITE });
        }
        for (op, expected) in [
            (DeviceOp::UploadLogos(list), vec![
                0x1b, 0x40, 0x1c, 0x71, 2,
                1, 0, 1, 0, 0x80, 0, 0, 0, 0, 0, 0, 0,
                1, 0, 1, 0, 0xe0, 0xe0, 0, 0, 0, 0, 0, 0,
            ]),
            (DeviceOp::ClearLogos, vec![0x1b, 0x40, 0x1c, 0x71, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
        ] {
            DEMO_WRITES.with_borrow_mut(Vec::clear);
            let outcome = run_device_op(
                BackendKind::Demo,
                gui.app.printers[0].clone(),
                gui.app.timeout,
                op,
            );
            outcome.result.unwrap();
            DEMO_WRITES.with_borrow(|writes| {
                assert_eq!(writes, &[expected])
            });
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_confirmation_expires_on_navigation_edits_and_operations() {
        let (mut gui, port, _) = logo_gui("logo_confirm");
        let ctx = egui::Context::default();
        for (tab, section, queue) in [
            (Tab::Dashboard, Section::Logo, false),
            (Tab::Settings, Section::Base, false),
            (Tab::Settings, Section::Logo, true),
        ] {
            gui.tab = Tab::Settings;
            gui.settings_section = Section::Logo;
            gui.settings_queue_tab = false;
            arm_logo(&mut gui, LogoAction::Upload);
            gui.tab = tab;
            gui.settings_section = section;
            gui.settings_queue_tab = queue;
            draw_once(&mut gui, &ctx, sized(900., 560.));
            assert!(gui.pending_logo.is_none());
        }
        gui.settings_queue_tab = false;
        arm_logo(&mut gui, LogoAction::Clear);
        gui.select_printer(1);
        assert!(gui.pending_logo.is_none());
        gui.select_printer(0);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        assert!(gui.pending_logo.is_none());
        gui.poll_jobs();
        arm_logo(&mut gui, LogoAction::Clear);
        gui.logo_drafts.get_mut(&port).unwrap().list.remove(0);
        gui.confirm_logos();
        assert!(gui.pending_logo.is_none());
        assert!(!gui.selected_busy());
        arm_logo(&mut gui, LogoAction::Upload);
        gui.confirm_logos();
        assert!(!gui.selected_busy());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_jobs_follow_the_original_printer_and_limit_each_drop() {
        let (mut gui, port, path) = logo_gui("logo_jobs");
        let other = gui.app.printers[1].port_name.clone();
        gui.read_logos(other.clone(), vec![path; DROP_LIMIT + 2]);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.poll_jobs();
        assert!(gui.pending_logo.is_none());
        assert_eq!(gui.logo_drafts[&other].list.entries().len(), DROP_LIMIT);
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 1);
        arm_logo(&mut gui, LogoAction::Upload);
        draw_once(&mut gui, &egui::Context::default(), sized(900., 560.));
        assert!(!gui.selected_busy());
        gui.confirm_logos();
        assert!(gui.selected_busy());
        gui.select_printer(1);
        gui.poll_jobs();
        let name = gui.printer_name(&gui.app.printers[0]);
        assert!(gui.toast.as_ref().unwrap().message.contains(&name));
        assert!(!gui.logo_drafts[&port].dirty);
        assert!(gui.logo_drafts[&other].dirty);
        assert_eq!(
            stored_logos::load(&gui.app.settings_dir, &port)
                .unwrap()
                .entries()[0]
                .rows,
            [0x80]
        );
        assert!(stored_logos::load(&gui.app.settings_dir, &other)
            .unwrap()
            .entries()
            .is_empty());
        gui.select_printer(0);
        arm_logo(&mut gui, LogoAction::Clear);
        gui.confirm_logos();
        gui.select_printer(1);
        gui.poll_jobs();
        assert!(stored_logos::load(&gui.app.settings_dir, &port)
            .unwrap()
            .entries()
            .is_empty());
        assert!(gui.logo_drafts[&other].dirty);
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn a_drop_during_loading_uses_the_original_printer_and_paper_width() {
        let (mut gui, port, path) = logo_gui("queued_drop");
        image::GrayImage::new(576, 8).save(&path).unwrap();
        gui.app.settings.set("paper_width", SettingValue::Number(58)).unwrap();
        gui.read_logos(port.clone(), Vec::new());
        gui.read_logos(port.clone(), vec![path]);
        gui.select_printer(1);
        gui.poll_jobs();
        let entries = gui.logo_drafts[&port].list.entries();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].width_bytes, 48);
        assert!(gui.queued_drops.is_empty());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn an_interrupted_worker_marks_only_the_original_upload_as_uncertain() {
        let (mut gui, port, _) = logo_gui("interrupted_upload");
        let key = JobKey::device(gui.app.selected_printer().unwrap());
        let draft = gui.logo_drafts.get_mut(&port).unwrap();
        draft.dirty = false;
        draft.writing = Some((key.clone(), LogoAction::Upload));
        gui.select_printer(1);
        gui.job_failed(&key, "The worker stopped unexpectedly.".into());
        let draft = &gui.logo_drafts[&port];
        assert!(draft.writing.is_none() && draft.uncertain && draft.dirty);
        assert_eq!(gui.logo_drafts.len(), 1);
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn failed_logo_opens_preserve_prior_uncertainty_and_report_the_cause() {
        let (mut gui, port, _) = logo_gui("logo_open_failure");
        let list = gui.logo_drafts[&port].list.clone();
        let ctx = egui::Context::default();
        for action in [LogoAction::Clear, LogoAction::Upload] {
            for (uncertain, dirty) in [(false, false), (false, true), (true, false), (true, true)] {
                let draft = gui.logo_drafts.get_mut(&port).unwrap();
                draft.uncertain = uncertain;
                draft.dirty = dirty;
                arm_logo(&mut gui, action);
                FAIL_DEMO_OPEN.set(true);
                gui.confirm_logos();
                gui.poll_jobs();
                let draft = &gui.logo_drafts[&port];
                assert!(draft.writing.is_none());
                assert_eq!(draft.uncertain, uncertain);
                assert_eq!(draft.dirty, dirty);
                assert_eq!(draft.list, list);
                let error = gui.app.last_error.as_ref().unwrap();
                let operation = match action {
                    LogoAction::Upload => "upload",
                    LogoAction::Clear => "clear operation",
                };
                assert_eq!(
                    error,
                    &format!(
                        "The logo {operation} failed, and the printer's stored logos are unchanged by this attempt. \
                         The simulated printer could not be opened."
                    )
                );
                assert_eq!(
                    logo_text(&mut gui, &ctx).contains("These changes have not been uploaded yet."),
                    dirty && !uncertain
                );
            }
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn failed_logo_writes_leave_the_printer_contents_unknown() {
        let (mut gui, port, _) = logo_gui("logo_failure");
        for action in [LogoAction::Clear, LogoAction::Upload] {
            let draft = gui.logo_drafts.get_mut(&port).unwrap();
            draft.dirty = false;
            draft.uncertain = false;
            arm_logo(&mut gui, action);
            FAIL_DEMO_WRITE.set(true);
            gui.confirm_logos();
            gui.poll_jobs();
            let draft = &gui.logo_drafts[&port];
            assert!(draft.uncertain);
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains("contents are unknown"));
            assert!(error.contains("simulated write failed"));
            assert_eq!(draft.dirty, action == LogoAction::Upload);
            assert_eq!(draft.list.entries().len(), 1);
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_storage_errors_keep_files_and_distinguish_printer_success() {
        let (mut gui, port, path) = logo_gui("logo_storage");
        let blocked = gui.app.settings_dir.join("logos");
        std::fs::write(&blocked, b"preserve").unwrap();
        gui.logo_drafts.clear();
        gui.read_logos(port.clone(), Vec::new());
        gui.poll_jobs();
        assert!(gui.logo_drafts[&port]
            .load_error
            .as_ref()
            .unwrap()
            .contains("load"));
        gui.read_logos(port.clone(), vec![path]);
        gui.poll_jobs();
        assert!(gui.logo_drafts[&port].dirty);
        for (action, reason) in [
            (LogoAction::Upload, "save the uploaded"),
            (LogoAction::Clear, "remove the saved"),
        ] {
            arm_logo(&mut gui, action);
            gui.confirm_logos();
            gui.poll_jobs();
            let error = gui.app.last_error.as_ref().unwrap();
            assert!(error.contains("printer accepted the data") && error.contains(reason));
            assert_eq!(std::fs::read(&blocked).unwrap(), b"preserve");
        }
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn logo_drop_is_scoped_to_the_tab_and_checks_the_total_size() {
        #[derive(Debug)]
        struct Dropped(PathBuf);
        impl egui::DroppedFile for Dropped {
            fn path(&self) -> &std::path::Path {
                &self.0
            }
            fn bytes(&self) -> Result<Vec<u8>, String> {
                panic!("The GUI should use the file path.")
            }
        }
        let (mut gui, port, path) = logo_gui("logo_drop");
        image::GrayImage::new(384, 1024).save(&path).unwrap();
        let input = || {
            let mut input = sized(900., 560.);
            let file = std::sync::Arc::new(Dropped(path.clone()));
            input.dropped_files = vec![file.clone(), file];
            input
        };
        let ctx = egui::Context::default();
        gui.tab = Tab::Tools;
        draw_once(&mut gui, &ctx, input());
        gui.poll_jobs();
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 1);
        gui.tab = Tab::Settings;
        arm_logo(&mut gui, LogoAction::Upload);
        draw_once(&mut gui, &ctx, input());
        gui.poll_jobs();
        assert!(gui.pending_logo.is_none());
        assert_eq!(gui.logo_drafts[&port].list.entries().len(), 2);
        assert!(gui.app.last_error.as_ref().unwrap().contains("65536"));
        assert!(!gui.selected_busy());
        std::fs::remove_dir_all(gui.app.settings_dir).unwrap();
    }

    #[test]
    fn print_stored_logo_sends_only_valid_slots() {
        let mut gui = demo_gui("stored_logo");
        gui.select_printer(0);
        let print = |slot| {
            run_device_op(
                BackendKind::Demo,
                gui.app.printers[0].clone(),
                gui.app.timeout,
                DeviceOp::PrintStoredLogo(slot),
            )
        };
        for slot in [1, 64] {
            let outcome = print(slot);
            assert_eq!(outcome.result, Ok(()));
            let sent = outcome
                .log
                .iter()
                .find(|entry| entry.kind == LogKind::Sent)
                .unwrap();
            let prefix = format!("TX 1B 40 1C 70 {slot:02X} 00");
            assert!(sent.message.starts_with(&prefix));
        }
        for slot in [0, 65] {
            let outcome = print(slot);
            assert_eq!(
                outcome.result,
                Err("choose a logo slot from 1 to 64 first".into())
            );
            assert!(outcome.log.iter().all(|entry| entry.kind != LogKind::Sent));
        }
    }

    #[test]
    fn apply_messages_identify_the_settings_and_the_receiving_printer() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("apply_messages");
        gui.select_printer(0);
        gui.app.settings.set_text("network_mac", "02-00-00-00-00-01").unwrap();
        let settings = gui.app.settings.clone();
        let other = gui.printer_name(&gui.app.printers[1]);
        let mut check = |op, index: usize, expected: &str| {
            let printer = gui.app.printers[index].clone();
            let outcome = run_device_op(BackendKind::Demo, printer, gui.app.timeout, op);
            assert_eq!(outcome.result, Ok(()));
            gui.finish_device_op("Apply", outcome);
            assert_eq!(gui.toast.take().unwrap().message, expected);
        };
        for group in ConfigGroup::ALL {
            let expected = match group {
                ConfigGroup::BlackMark => "The printer received the black mark settings.",
                ConfigGroup::PaperSave => "The printer received the paper-saving settings.",
                ConfigGroup::PrintWidth => "The printer received the settings for print width mode.",
                ConfigGroup::Ethernet => "The printer received the Ethernet address settings.",
                ConfigGroup::EthernetMac => "The printer received the Ethernet MAC address settings.",
                ConfigGroup::Alarms => "The printer received the sound and light alarm settings.",
            };
            check(DeviceOp::ApplyGroup(settings.clone(), group), 0, expected);
        }
        check(
            DeviceOp::Apply(settings.clone()),
            0,
            "The printer received the profile's mode settings.",
        );
        check(
            DeviceOp::Apply(settings.clone()),
            1,
            &format!("{other} received the profile's mode settings."),
        );
        check(
            DeviceOp::ApplyGroup(settings.clone(), ConfigGroup::Ethernet),
            1,
            &format!("{other} received the Ethernet address settings."),
        );
        let mut changed = settings;
        changed.set_text("network_mac", "02-00-00-00-00-02").unwrap();
        check(
            DeviceOp::ApplyGroup(changed.clone(), ConfigGroup::EthernetMac),
            0,
            "The printer received the Ethernet MAC address settings as they were when sending began.",
        );
        check(
            DeviceOp::Apply(changed),
            0,
            "The printer received the profile's mode settings as they were when sending began.",
        );
    }

    #[test]
    fn one_operation_per_device_at_a_time() {
        let mut gui = demo_gui("busy");
        gui.select_printer(0);
        let key = JobKey::device(gui.app.selected_printer().unwrap());
        gui.jobs.running.insert(key, "Something".into());
        assert!(!gui.device_ready());
        gui.start_device_op("Initialize", DeviceOp::Initialize);
        // Refused: nothing new queued.
        assert!(gui.jobs.rx.try_recv().is_err());
        assert!(gui.toast.as_ref().is_some_and(|t| !t.ok));
    }

    #[test]
    fn switching_printers_with_unsaved_changes_asks_first() {
        let mut gui = demo_gui("switch");
        gui.select_printer(0);
        gui.app.set_setting("buzzer", SettingValue::Number(1)).ok();
        gui.app.dirty = true;
        let edited = gui.app.settings.clone();
        gui.request_select(1);
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert_eq!(
            gui.confirm,
            Some(Confirm::SwitchPrinter(
                gui.app.printers[1].port_name.clone(),
                gui.printer_name(&gui.app.printers[1])
            ))
        );
        // Refresh keeps the edits and the selection.
        gui.refresh();
        gui.poll_jobs();
        assert_eq!(gui.app.selected, Some(0));
        assert_eq!(gui.app.settings, edited);
        assert!(gui.app.has_unsaved_changes());
        // Re-selecting the same printer keeps them too.
        gui.request_select(0);
        assert!(gui.app.has_unsaved_changes());
    }

    #[test]
    fn confirmation_expires_when_the_printer_or_group_values_change() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("confirmation");
        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.select_printer(1);
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.reload_settings();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.reset_settings();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        let dhcp = gui.app.settings.get_bool("network_dhcp");
        gui.edit_setting("network_dhcp", SettingValue::Bool(!dhcp)).unwrap();
        assert_eq!(gui.pending_group, None);

        gui.pending_group = Some(ConfigGroup::Ethernet);
        gui.edit_setting("network_ip", SettingValue::Text("192.0.2.1".into())).unwrap();
        assert_eq!(gui.pending_group, None);
    }

    #[test]
    fn invalid_text_prevents_export_from_overwriting_a_file() {
        let mut gui = demo_gui("invalid_export");
        std::fs::create_dir_all(&gui.app.settings_dir).unwrap();
        let path = gui.app.settings_dir.join("export.ini");
        std::fs::write(&path, "preserved").unwrap();
        gui.ini_path = path.to_str().unwrap().to_owned();
        gui.text_edits.insert("network_ip", ("192.0.".into(), "Invalid address.".into()));
        gui.export_ini();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "preserved");
        assert_eq!(gui.app.last_error.as_deref(), Some("Correct the highlighted fields before exporting."));
        std::fs::remove_dir_all(&gui.app.settings_dir).unwrap();
    }

    #[test]
    fn invalid_text_blocks_its_group_and_whole_profile_operations() {
        use rongta_settings::ConfigGroup;

        let mut gui = demo_gui("invalidgroup");
        gui.tab = Tab::Settings;
        gui.settings_section = Section::Communication;
        gui.settings_part = Part::Network;
        gui.pending_group = Some(ConfigGroup::Ethernet);
        let text = "192.0.".to_string();
        let error = gui.app.set_setting("network_ip", SettingValue::Text(text.clone())).unwrap_err();
        gui.text_edits.insert("network_ip", (text, error));
        draw_once(&mut gui, &egui::Context::default(), sized(1180.0, 760.0));
        assert_eq!(gui.pending_group, None);
        assert!(!gui.group_valid(ConfigGroup::Ethernet));
        assert!(gui.group_valid(ConfigGroup::EthernetMac));
        assert!(!gui.save_settings());
        gui.start_device_op("Apply settings", DeviceOp::Apply(gui.app.settings.clone()));
        assert!(gui.jobs.is_idle());
        assert!(gui.app.last_error.is_some());
    }

    #[test]
    fn invalid_text_is_kept_for_editing_but_not_stored() {
        let mut gui = demo_gui("text");
        let Some(def) = SETTING_DEFS.iter().find(|d| {
            matches!(
                d.kind,
                Kind::Text {
                    format: rongta_settings::TextFormat::Ipv4,
                    ..
                }
            )
        }) else {
            return;
        };
        let before = gui.app.settings.get(def.id).cloned();
        let err = gui
            .app
            .set_setting(def.id, SettingValue::Text("192.168.".into()));
        assert!(err.is_err());
        assert_eq!(gui.app.settings.get(def.id).cloned(), before);
        gui.text_edits.clear();
    }

    #[test]
    fn barcode_and_qr_errors_are_reported() {
        let mut gui = demo_gui("codes");
        gui.tools.qr_data.clear();
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "x".repeat(rongta_escpos::QR_MAX_DATA + 1);
        assert!(gui.qr_escpos().is_err());
        gui.tools.qr_data = "hello".into();
        assert!(gui.qr_escpos().is_ok());
        // EAN-13 needs digits.
        gui.tools.barcode_kind = 2;
        gui.tools.barcode_data = "not digits".into();
        assert!(gui.barcode_escpos().is_err());
        gui.tools.barcode_kind = 8;
        gui.tools.barcode_data = "ABC-123".into();
        assert!(gui.barcode_escpos().is_ok());
    }

    #[test]
    fn panicking_jobs_are_reported() {
        let mut gui = demo_gui("panic");
        gui.jobs
            .start(JobKey::Enumerate, "Refresh", || panic!("boom"))
            .unwrap();
        gui.poll_jobs();
        assert!(gui.jobs.is_idle());
        assert!(gui
            .app
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains("boom")));
    }

    #[cfg(not(windows))]
    #[test]
    fn saving_without_a_windows_port_reports_success() {
        let mut gui = demo_gui("save");
        gui.select_printer(0);
        gui.app.dirty = true;
        assert!(gui.save_settings());
        assert!(!gui.app.has_unsaved_changes());
        assert!(gui.toast.as_ref().is_some_and(|t| t.ok));
        let _ = std::fs::remove_dir_all(&gui.app.settings_dir);
    }
}
