//! Printer settings shared by the GUI, the CLI and the Windows driver.
//!
//! The original `PrinterTool.exe` configured a printer through a set of
//! dialogs and then pushed ESC/POS commands through `ToolUseDll.dll`. This
//! crate describes those settings once, as data:
//!
//! * the GUI renders every setting from [`SETTING_DEFS`],
//! * [`PrinterSettings::to_escpos`] encodes the profile mode settings,
//! * the Windows driver generator turns the same table into GPD features so
//!   the settings also appear in the normal Windows printer property sheets,
//! * [`PrinterSettings::to_ini`] persists them on disk.
//!
//! Adding a setting in one place therefore makes it available everywhere.

use std::collections::BTreeMap;
use std::fmt;

pub mod ini;

/// Logical group of settings, used for the GUI tabs and the INI sections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Base,
    Paper,
    Cut,
    Control,
    Print,
    Heat,
    BlackMark,
    Communication,
    Logo,
}

impl Section {
    pub const ALL: [Section; 9] = [
        Section::Base,
        Section::Paper,
        Section::Cut,
        Section::Control,
        Section::Print,
        Section::Heat,
        Section::BlackMark,
        Section::Communication,
        Section::Logo,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Section::Base => "Base",
            Section::Paper => "Paper",
            Section::Cut => "Cut",
            Section::Control => "Control",
            Section::Print => "Print",
            Section::Heat => "Heat",
            Section::BlackMark => "Black mark",
            Section::Communication => "Communication",
            Section::Logo => "Logo / firmware",
        }
    }

    /// Stable key used in the INI file.
    pub fn key(self) -> &'static str {
        match self {
            Section::Base => "base",
            Section::Paper => "paper",
            Section::Cut => "cut",
            Section::Control => "control",
            Section::Print => "print",
            Section::Heat => "heat",
            Section::BlackMark => "black_mark",
            Section::Communication => "communication",
            Section::Logo => "logo",
        }
    }

    /// The section with this INI name, in any case.
    pub fn from_key(key: &str) -> Option<Self> {
        Section::ALL
            .into_iter()
            .find(|s| s.key().eq_ignore_ascii_case(key))
    }
}

/// One selectable value of an enumerated setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub value: u32,
    pub label: &'static str,
}

/// Type and range of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A fixed list of values.
    Enum(&'static [Choice]),
    /// On/off switch.
    Toggle,
    /// Numeric value with a range.
    Number {
        min: u32,
        max: u32,
        step: u32,
        unit: &'static str,
    },
    /// Numeric value whose range includes negative numbers. Never part of the
    /// GPD, whose option names are built from unsigned values.
    Signed {
        min: i32,
        max: i32,
        step: u32,
        unit: &'static str,
    },
    /// Free text (network names, keys, ...).
    ///
    /// `max_len` is in UTF-8 bytes. Secret values are never included in
    /// [`PrinterSettings::to_ini_without_secrets`].
    Text {
        max_len: usize,
        secret: bool,
        format: TextFormat,
    },
}

/// Accepted content of a [`Kind::Text`] setting. Control characters
/// (including NUL) are rejected for every format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextFormat {
    /// Any text without control characters.
    Free,
    /// A dotted-quad IPv4 address.
    Ipv4,
    /// Printable ASCII (0x20..=0x7E) only, e.g. WPA passphrases.
    PrintableAscii,
    /// Empty (not set) or a MAC address: six hex pairs separated by `-` or `:`.
    Mac,
}

/// Where a setting is exposed to Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gpd {
    /// Not part of the driver's GPD.
    Hidden,
    /// Shown on the printer property sheet (device setting).
    PrinterProperty,
    /// Shown in printing preferences (document setting).
    DocumentProperty,
}

/// How a setting reaches the printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apply {
    /// The setting has an ESC/POS command. [`PrinterSettings::to_escpos`]
    /// includes only profile modes. [`PrinterSettings::action_escpos`]
    /// encodes one-shot actions separately.
    EscPos,
    /// Part of a command that needs more than one setting (handled together).
    Composite,
    /// Stored only (INI profile). There is no ESC/POS
    /// encoder for these settings, so nothing in this version sends them to
    /// the printer. (`auto_cut` gates the cut in
    /// [`PrinterSettings::action_escpos`] and the GPD's default cut option,
    /// but `action_escpos` has no caller outside tests in this version and
    /// the GPD is generated from the built-in defaults, so a stored
    /// `auto_cut` value has no effect.)
    Stored,
    /// A Rongta configuration frame ([`rongta_escpos::rp332`]), read from
    /// Rongta's PrinterTool. Sent only when the user applies the setting's
    /// [`ConfigGroup`] explicitly, never with a print job.
    Config,
    /// Not supported on the RP332: no working command is known. Stored in
    /// profiles only, never sent.
    Unsupported,
}

/// A value of one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    Number(u32),
    /// Value of a [`Kind::Signed`] setting.
    Signed(i32),
    Bool(bool),
    Text(String),
}

impl SettingValue {
    /// The value as an unsigned number; `None` for text and negative numbers.
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            SettingValue::Number(n) => Some(*n),
            SettingValue::Signed(n) => u32::try_from(*n).ok(),
            SettingValue::Bool(b) => Some(u32::from(*b)),
            SettingValue::Text(_) => None,
        }
    }

    /// The value as a signed number; `None` for text and numbers above
    /// [`i32::MAX`].
    pub fn as_i32(&self) -> Option<i32> {
        match self {
            SettingValue::Number(n) => i32::try_from(*n).ok(),
            SettingValue::Signed(n) => Some(*n),
            SettingValue::Bool(b) => Some(i32::from(*b)),
            SettingValue::Text(_) => None,
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            SettingValue::Bool(b) => *b,
            SettingValue::Number(n) => *n != 0,
            SettingValue::Signed(n) => *n != 0,
            SettingValue::Text(s) => !s.is_empty(),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            SettingValue::Text(s) => Some(s),
            _ => None,
        }
    }
}

impl fmt::Display for SettingValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SettingValue::Number(n) => write!(f, "{n}"),
            SettingValue::Signed(n) => write!(f, "{n}"),
            SettingValue::Bool(b) => write!(f, "{}", if *b { "on" } else { "off" }),
            SettingValue::Text(s) => write!(f, "{s}"),
        }
    }
}

/// Description of one configurable setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingDef {
    /// Stable machine name (also the INI key and the GPD feature source).
    pub id: &'static str,
    pub section: Section,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    /// Default value, parsed according to `kind`.
    pub default: &'static str,
    pub gpd: Gpd,
    pub apply: Apply,
    /// GPD feature name; required when `gpd != Hidden`.
    pub gpd_feature: &'static str,
    /// The command is a one-shot physical action (cut, feed, beep, drawer
    /// kick) rather than a printer mode. Actions are never part of
    /// [`PrinterSettings::to_escpos`] or [`PrinterSettings::gpd_features`]
    /// (which Unidrv sends at `DOC_SETUP`); they are only emitted by
    /// [`PrinterSettings::action_escpos`] and
    /// [`PrinterSettings::action_gpd_features`].
    pub action: bool,
}

impl SettingDef {
    /// True for secret text settings (Wi-Fi key, ...).
    pub fn is_secret(&self) -> bool {
        matches!(self.kind, Kind::Text { secret: true, .. })
    }

    /// Returns true for settings stored only in the Windows queue. The print
    /// ticket holds document settings, and printer properties hold printer
    /// settings. They are never written to the INI profile, and values for
    /// them found there are dropped.
    pub fn in_queue(&self) -> bool {
        self.queue_feature().is_some()
    }

    /// Name of the feature of the generated GPD that holds this setting in
    /// the queue, or `None` when the setting is not kept in the queue.
    ///
    /// Two settings have a GPD feature name but are not kept under it:
    /// `paper_width` (the standard PaperSize feature carries the width, so
    /// the GPD has no PaperWidth feature) and `cut_mode` (the generator's
    /// own [`QUEUE_FEATURE_PAPER_CUT`] feature carries the cut, together
    /// with whether to cut at all).
    pub fn queue_feature(&self) -> Option<&'static str> {
        if self.gpd == Gpd::Hidden || self.apply != Apply::EscPos {
            return None;
        }
        match self.id {
            "paper_width" => None,
            "cut_mode" => Some(QUEUE_FEATURE_PAPER_CUT),
            _ => Some(self.gpd_feature),
        }
    }

    /// Where the queue keeps this setting, `None` when it is not a queue
    /// setting (see [`SettingDef::in_queue`]).
    pub fn queue_store(&self) -> Option<QueueStore> {
        self.queue_feature()?;
        match self.gpd {
            Gpd::DocumentProperty => Some(QueueStore::PrintTicket),
            Gpd::PrinterProperty => Some(QueueStore::PrinterProperty),
            Gpd::Hidden => None,
        }
    }
}

/// GPD feature of the generated driver that carries `cut_mode` (and the
/// choice not to cut) in the queue.
pub const QUEUE_FEATURE_PAPER_CUT: &str = "PaperCut";

/// Keys of earlier versions that are no longer settings and are skipped when
/// a profile is read: the feed is `feed_mm` now, itself a queue setting.
pub const RETIRED_KEYS: &[&str] = &["feed_lines", "line_spacing"];

/// Where the Windows queue keeps a queue setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueStore {
    /// A document setting: part of the queue's print ticket (per user, or
    /// the queue's default for every user).
    PrintTicket,
    /// A printer setting: a printer property of the queue (Unidrv keeps it
    /// with the printer, not in the ticket).
    PrinterProperty,
}

/// True when `id` names a setting kept in the Windows queue (see
/// [`SettingDef::in_queue`]).
pub fn in_queue(id: &str) -> bool {
    def(id).is_some_and(SettingDef::in_queue)
}

/// The settings kept in the Windows queue, in table order.
pub fn queue_defs() -> impl Iterator<Item = &'static SettingDef> {
    SETTING_DEFS.iter().filter(|d| d.in_queue())
}

/// True for the keys that must not be stored where other users can read them
/// or beside the Windows queue: secret settings, queue settings and
/// [`RETIRED_KEYS`].
pub fn is_unstored_key(id: &str) -> bool {
    is_secret(id) || in_queue(id) || RETIRED_KEYS.contains(&id)
}

// ---------------------------------------------------------------------------
// Choice tables
// ---------------------------------------------------------------------------

const SPEED_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "High",
    },
    Choice {
        value: 1,
        label: "Medium",
    },
    Choice {
        value: 2,
        label: "Low",
    },
];

const PAPER_WIDTH_CHOICES: &[Choice] = &[
    Choice {
        value: 58,
        label: "58 mm (384 dots)",
    },
    Choice {
        value: 76,
        label: "76 mm (512 dots)",
    },
    Choice {
        value: 80,
        label: "80 mm (576 dots)",
    },
];

const CODE_PAGE_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "PC437 (US)",
    },
    Choice {
        value: 1,
        label: "Katakana",
    },
    Choice {
        value: 2,
        label: "PC850 (Multilingual)",
    },
    Choice {
        value: 3,
        label: "PC860 (Portuguese)",
    },
    Choice {
        value: 4,
        label: "PC863 (Canadian-French)",
    },
    Choice {
        value: 5,
        label: "PC865 (Nordic)",
    },
    Choice {
        value: 16,
        label: "WPC1252",
    },
    Choice {
        value: 17,
        label: "PC866 (Cyrillic #2)",
    },
    Choice {
        value: 18,
        label: "PC852 (Latin 2)",
    },
    Choice {
        value: 19,
        label: "PC858",
    },
    Choice {
        value: 255,
        label: "User defined",
    },
];

const FONT_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Font A (12 x 24)",
    },
    Choice {
        value: 1,
        label: "Font B (9 x 17)",
    },
];

const ALIGN_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Left",
    },
    Choice {
        value: 1,
        label: "Center",
    },
    Choice {
        value: 2,
        label: "Right",
    },
];

const CUT_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Full cut",
    },
    Choice {
        value: 1,
        label: "Partial cut",
    },
];

const BUZZER_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Off",
    },
    Choice {
        value: 1,
        label: "Short beep",
    },
    Choice {
        value: 2,
        label: "Long beep",
    },
];

const BAUD_CHOICES: &[Choice] = &[
    Choice {
        value: 9600,
        label: "9600",
    },
    Choice {
        value: 19200,
        label: "19200",
    },
    Choice {
        value: 38400,
        label: "38400",
    },
    Choice {
        value: 57600,
        label: "57600",
    },
    Choice {
        value: 115200,
        label: "115200",
    },
];

const PARITY_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "None",
    },
    Choice {
        value: 1,
        label: "Odd",
    },
    Choice {
        value: 2,
        label: "Even",
    },
];

const STOP_BITS_CHOICES: &[Choice] = &[
    Choice {
        value: 1,
        label: "1",
    },
    Choice {
        value: 2,
        label: "2",
    },
];

const HANDSHAKE_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "None",
    },
    Choice {
        value: 1,
        label: "XON/XOFF",
    },
    Choice {
        value: 2,
        label: "RTS/CTS",
    },
    Choice {
        value: 3,
        label: "DTR/DSR",
    },
];

const WIFI_MODE_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Station (join network)",
    },
    Choice {
        value: 1,
        label: "Access point",
    },
];

const PAPER_SAVE_RATE_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "None",
    },
    Choice {
        value: 1,
        label: "25%",
    },
    Choice {
        value: 2,
        label: "50%",
    },
    Choice {
        value: 3,
        label: "75%",
    },
];

const PRINT_WIDTH_MODE_CHOICES: &[Choice] = &[
    Choice {
        value: 80,
        label: "80 mm",
    },
    Choice {
        value: 58,
        label: "58 mm",
    },
];

const DUPLEX_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Auto",
    },
    Choice {
        value: 1,
        label: "100M full duplex",
    },
    Choice {
        value: 2,
        label: "100M half duplex",
    },
    Choice {
        value: 3,
        label: "10M full duplex",
    },
    Choice {
        value: 4,
        label: "10M half duplex",
    },
];

const PRINT_MODE_CHOICES: &[Choice] = &[
    Choice {
        value: 0,
        label: "Standard",
    },
    Choice {
        value: 1,
        label: "Page mode",
    },
];

// ---------------------------------------------------------------------------
// The setting table
// ---------------------------------------------------------------------------

macro_rules! def {
    ($id:literal, $section:ident, $label:literal, $help:literal, $kind:expr, $default:literal,
     $gpd:ident, $apply:ident, $feature:literal) => {
        def!(@build $id, $section, $label, $help, $kind, $default, $gpd, $apply, $feature, false)
    };
    ($id:literal, $section:ident, $label:literal, $help:literal, $kind:expr, $default:literal,
     $gpd:ident, $apply:ident, $feature:literal, action) => {
        def!(@build $id, $section, $label, $help, $kind, $default, $gpd, $apply, $feature, true)
    };
    (@build $id:literal, $section:ident, $label:literal, $help:literal, $kind:expr,
     $default:literal, $gpd:ident, $apply:ident, $feature:literal, $action:literal) => {
        SettingDef {
            id: $id,
            section: Section::$section,
            label: $label,
            help: $help,
            kind: $kind,
            default: $default,
            gpd: Gpd::$gpd,
            apply: Apply::$apply,
            gpd_feature: $feature,
            action: $action,
        }
    };
}

/// Every setting.
///
/// The queue settings also become features of the installed driver, and print
/// tickets, printer properties and scripts select their options by name
/// (`V` and the option's value). Options are therefore only ever added: a
/// value never gets another meaning, and the value of a removed option stays
/// unused. A test pins the name and command of each option.
///
/// The installer refuses a PC that has another version of the driver files,
/// so the label, default, options and commands of a setting with a GPD feature
/// cannot change without a new driver file. The help texts can; they are not
/// part of it.
pub const SETTING_DEFS: &[SettingDef] = &[
    // Base --------------------------------------------------------------
    def!(
        "density",
        Base,
        "Print density",
        "Not supported on the RP332 (no working command found). Rongta sets density only as Light or Dark inside its base write, which also resends baud, code page and seven other fields. wrongta no longer sends GS ( K.",
        Kind::Number {
            min: 0,
            max: 15,
            step: 1,
            unit: ""
        },
        "8",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "speed",
        Base,
        "Print speed",
        "Not supported on the RP332 (no working command found). Setting it in Rongta's tools had no effect on the RP332.",
        Kind::Enum(SPEED_CHOICES),
        "0",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "paper_width",
        Base,
        "Paper width",
        "Width of the installed paper roll.",
        Kind::Enum(PAPER_WIDTH_CHOICES),
        "80",
        PrinterProperty,
        EscPos,
        "PaperWidth"
    ),
    def!(
        "print_width_mode",
        Base,
        "Print width mode",
        "Rongta's 80 print mode: the printer's own 80 mm or 58 mm print width.",
        Kind::Enum(PRINT_WIDTH_MODE_CHOICES),
        "80",
        Hidden,
        Config,
        ""
    ),
    def!(
        "code_page",
        Base,
        "Code page",
        "Character table used for single-byte text. For the option named PC866 (17), Rongta's command set lists Windows-1253 (Greek); print a sample before relying on it.",
        Kind::Enum(CODE_PAGE_CHOICES),
        "0",
        DocumentProperty,
        EscPos,
        "CodePage"
    ),
    def!(
        "font",
        Base,
        "Font",
        "Built-in character font.",
        Kind::Enum(FONT_CHOICES),
        "0",
        DocumentProperty,
        EscPos,
        "Font"
    ),
    def!(
        "chinese_mode",
        Base,
        "Chinese mode",
        "Multi-byte Chinese character mode. The printer stays in this mode after a job. Turn it off if another program prints accented letters without choosing the mode itself.",
        Kind::Toggle,
        "on",
        DocumentProperty,
        EscPos,
        "ChineseMode"
    ),
    def!(
        "print_mode",
        Base,
        "Print mode",
        "Page mode is unsupported on the RP332 because it ignored ESC L in testing.",
        Kind::Enum(PRINT_MODE_CHOICES),
        "0",
        Hidden,
        Unsupported,
        ""
    ),
    // Paper -------------------------------------------------------------
    // This replaces `feed_lines` (ESC d) and `line_spacing` (ESC 3) because a
    // LineSpacing feature with 256 options made AddPrinter fail with error
    // 1003. Like the vendor's FeedPaper feature, it uses ESC J for an exact
    // feed. Loading a profile skips the two old keys (see `ini::decode_lenient`).
    def!(
        "feed_mm",
        Paper,
        "Feed after print",
        "Exact paper feed after each page, before the cut (0 = none).",
        Kind::Number {
            min: 0,
            max: 30,
            step: 1,
            unit: "mm"
        },
        "11",
        DocumentProperty,
        EscPos,
        "FeedAfterPrint",
        action
    ),
    def!(
        "paper_save",
        Paper,
        "Paper save",
        "Replaced by the five paper save settings (Rongta's paper save page). Kept for old profiles, never sent.",
        Kind::Number {
            min: 0,
            max: 100,
            step: 5,
            unit: "%"
        },
        "0",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "paper_save_top",
        Paper,
        "Delete blank space at top",
        "Paper save: remove blank space at the top of a receipt.",
        Kind::Toggle,
        "off",
        Hidden,
        Config,
        ""
    ),
    def!(
        "paper_save_bottom",
        Paper,
        "Delete blank space below",
        "Paper save: remove blank space at the bottom of a receipt.",
        Kind::Toggle,
        "off",
        Hidden,
        Config,
        ""
    ),
    def!(
        "paper_save_line_interval",
        Paper,
        "Line interval cut rate",
        "Paper save: shorten the space between lines.",
        Kind::Enum(PAPER_SAVE_RATE_CHOICES),
        "0",
        Hidden,
        Config,
        ""
    ),
    def!(
        "paper_save_line_feed",
        Paper,
        "Line feed cut rate",
        "Paper save: shorten line feeds.",
        Kind::Enum(PAPER_SAVE_RATE_CHOICES),
        "0",
        Hidden,
        Config,
        ""
    ),
    def!(
        "paper_save_barcode",
        Paper,
        "Barcode height cut rate",
        "Paper save: shorten barcodes.",
        Kind::Enum(PAPER_SAVE_RATE_CHOICES),
        "0",
        Hidden,
        Config,
        ""
    ),
    def!(
        "left_margin",
        Paper,
        "Left margin",
        "Moves the print to the right, in dots (8 dots are 1 mm at 203 dpi). The page keeps its width, so whatever no longer fits on the right is not printed. Use it with a paper size narrower than the roll.",
        Kind::Number {
            min: 0,
            max: 255,
            step: 8,
            unit: "dots"
        },
        "0",
        DocumentProperty,
        EscPos,
        "LeftMargin"
    ),
    // Cut ---------------------------------------------------------------
    def!(
        "cut_mode",
        Cut,
        "Cut mode",
        "Full or partial cut after a job.",
        Kind::Enum(CUT_CHOICES),
        "1",
        DocumentProperty,
        EscPos,
        "CutMode",
        action
    ),
    def!(
        "auto_cut",
        Cut,
        "Automatic cut",
        "Cut at the end of every document.",
        Kind::Toggle,
        "on",
        PrinterProperty,
        Stored,
        "AutoCut"
    ),
    // Control -----------------------------------------------------------
    def!(
        "buzzer",
        Control,
        "Buzzer",
        "Beep after printing. The driver asks for beep times above the 1 to 9 that Rongta documents, so how long the printer beeps, or whether it does, depends on the model.",
        Kind::Enum(BUZZER_CHOICES),
        "0",
        DocumentProperty,
        EscPos,
        "Buzzer",
        action
    ),
    def!(
        "drawer_kick",
        Control,
        "Cash drawer",
        "Send the drawer kick pulse with each job.",
        Kind::Toggle,
        "off",
        PrinterProperty,
        EscPos,
        "CashDrawer",
        action
    ),
    def!(
        "panel_buttons",
        Control,
        "Panel buttons",
        "Allow the physical feed button.",
        Kind::Toggle,
        "on",
        PrinterProperty,
        EscPos,
        "PanelButtons"
    ),
    def!(
        "auto_reprint",
        Control,
        "Auto reprint",
        "Reprint the last receipt after an error.",
        Kind::Toggle,
        "off",
        PrinterProperty,
        Stored,
        "AutoReprint"
    ),
    def!(
        "alarm_beep",
        Control,
        "Alarm beep",
        "Sound and light alarm: beep.",
        Kind::Toggle,
        "off",
        Hidden,
        Config,
        ""
    ),
    def!(
        "alarm_light",
        Control,
        "Alarm light",
        "Sound and light alarm: light.",
        Kind::Toggle,
        "off",
        Hidden,
        Config,
        ""
    ),
    // Print -------------------------------------------------------------
    def!(
        "alignment",
        Print,
        "Alignment",
        "Horizontal alignment for text mode.",
        Kind::Enum(ALIGN_CHOICES),
        "0",
        DocumentProperty,
        EscPos,
        "Alignment"
    ),
    def!(
        "inverse",
        Print,
        "White on black",
        "Inverse printing.",
        Kind::Toggle,
        "off",
        DocumentProperty,
        EscPos,
        "Inverse"
    ),
    // Heat --------------------------------------------------------------
    def!(
        "heat_time",
        Heat,
        "Heat time",
        "Not supported on the RP332 (no working command found). Setting it in Rongta's tools had no effect on the RP332.",
        Kind::Number {
            min: 0,
            max: 255,
            step: 1,
            unit: ""
        },
        "80",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "heat_interval",
        Heat,
        "Heat interval",
        "Not supported on the RP332 (no working command found).",
        Kind::Number {
            min: 0,
            max: 255,
            step: 1,
            unit: ""
        },
        "20",
        Hidden,
        Unsupported,
        ""
    ),
    // Black mark --------------------------------------------------------
    def!(
        "black_mark",
        BlackMark,
        "Black mark mode",
        "Use paper with black marks and align to the mark.",
        Kind::Toggle,
        "off",
        Hidden,
        Config,
        ""
    ),
    def!(
        "black_mark_length",
        BlackMark,
        "Black mark length",
        "Distance between two marks.",
        Kind::Number {
            min: 0,
            max: 1000,
            step: 1,
            unit: "mm"
        },
        "200",
        Hidden,
        Config,
        ""
    ),
    def!(
        "black_mark_width",
        BlackMark,
        "Black mark width",
        "Width of the mark.",
        Kind::Number {
            min: 0,
            max: 100,
            step: 1,
            unit: "mm"
        },
        "20",
        Hidden,
        Config,
        ""
    ),
    def!(
        "black_mark_print_position",
        BlackMark,
        "Print start position",
        "Offset from the mark to the print position. Negative: before the mark.",
        Kind::Signed {
            min: -100,
            max: 100,
            step: 1,
            unit: "mm"
        },
        "10",
        Hidden,
        Config,
        ""
    ),
    def!(
        "black_mark_cut_position",
        BlackMark,
        "Cut position",
        "Offset from the mark to the cut position. Negative: before the mark.",
        Kind::Signed {
            min: -100,
            max: 100,
            step: 1,
            unit: "mm"
        },
        "10",
        Hidden,
        Config,
        ""
    ),
    // Communication -----------------------------------------------------
    def!(
        "serial_baud",
        Communication,
        "Baud rate",
        "Serial port speed.",
        Kind::Enum(BAUD_CHOICES),
        "115200",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "serial_bits",
        Communication,
        "Data bits",
        "Serial data bits.",
        Kind::Number {
            min: 5,
            max: 8,
            step: 1,
            unit: "bits"
        },
        "8",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "serial_parity",
        Communication,
        "Parity",
        "Serial parity.",
        Kind::Enum(PARITY_CHOICES),
        "0",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "serial_stop_bits",
        Communication,
        "Stop bits",
        "Serial stop bits.",
        Kind::Enum(STOP_BITS_CHOICES),
        "1",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "serial_handshake",
        Communication,
        "Handshake",
        "Serial flow control.",
        Kind::Enum(HANDSHAKE_CHOICES),
        "0",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "network_dhcp",
        Communication,
        "DHCP",
        "Obtain the network address automatically.",
        Kind::Toggle,
        "on",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_ip",
        Communication,
        "IP address",
        "Static IPv4 address.",
        Kind::Text {
            max_len: 15,
            secret: false,
            format: TextFormat::Ipv4
        },
        "192.168.1.100",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_mask",
        Communication,
        "Subnet mask",
        "Static IPv4 subnet mask.",
        Kind::Text {
            max_len: 15,
            secret: false,
            format: TextFormat::Ipv4
        },
        "255.255.255.0",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_gateway",
        Communication,
        "Gateway",
        "Static IPv4 gateway.",
        Kind::Text {
            max_len: 15,
            secret: false,
            format: TextFormat::Ipv4
        },
        "192.168.1.1",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_duplex",
        Communication,
        "Duplex mode",
        "Ethernet link speed and duplex.",
        Kind::Enum(DUPLEX_CHOICES),
        "0",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_mac",
        Communication,
        "MAC address",
        "Ethernet MAC address, applied on its own. Empty: not set.",
        Kind::Text {
            max_len: 17,
            secret: false,
            format: TextFormat::Mac
        },
        "",
        Hidden,
        Config,
        ""
    ),
    def!(
        "network_port",
        Communication,
        "TCP port",
        "Not supported on the RP332 (no working command found). Rongta's tool shows 9100 but never sends a port.",
        Kind::Number {
            min: 1,
            max: 65535,
            step: 1,
            unit: ""
        },
        "9100",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "wifi_mode",
        Communication,
        "Wi-Fi mode",
        "Not supported on the RP332: it has no Wi-Fi, and Rongta's Wi-Fi command 1F 77 is a paper mode command on other models, so it is never sent.",
        Kind::Enum(WIFI_MODE_CHOICES),
        "0",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "wifi_ssid",
        Communication,
        "Wi-Fi SSID",
        "Network name.",
        Kind::Text {
            max_len: 32,
            secret: false,
            format: TextFormat::Free
        },
        "",
        Hidden,
        Unsupported,
        ""
    ),
    def!(
        "wifi_key",
        Communication,
        "Wi-Fi key",
        "WPA/WEP key.",
        Kind::Text {
            max_len: 64,
            secret: true,
            format: TextFormat::PrintableAscii
        },
        "",
        Hidden,
        Unsupported,
        ""
    ),
    // Logo --------------------------------------------------------------
    def!(
        "logo_slot",
        Logo,
        "Logo slot",
        "Choose a slot for the Print stored logo button (FS p n 0, tested on an RP332), or select 0 for none. Upload or clear logos under \"Stored logos\" on the \"Logo / firmware\" tab. Either action replaces all stored logos, including those saved by other programs. Clearing also deletes the saved copies on this PC.",
        Kind::Number {
            min: 0,
            max: 64,
            step: 1,
            unit: ""
        },
        "0",
        Hidden,
        Stored,
        ""
    ),
];

/// Rongta configuration settings that are sent together by one explicit
/// "Apply" of the user. Each group's frames come from
/// [`rongta_escpos::rp332`]: what Rongta's PrinterTool sends. A printer test
/// showed the effect of paper save and print width mode on the RP332
/// ([`ConfigGroup::confirmed`]); the other groups were not tried on it. The
/// printer cannot report any of these values back, so the app keeps the
/// values it last wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigGroup {
    BlackMark,
    PaperSave,
    PrintWidth,
    Ethernet,
    EthernetMac,
    Alarms,
}

impl ConfigGroup {
    pub const ALL: [ConfigGroup; 6] = [
        ConfigGroup::BlackMark,
        ConfigGroup::PaperSave,
        ConfigGroup::PrintWidth,
        ConfigGroup::Ethernet,
        ConfigGroup::EthernetMac,
        ConfigGroup::Alarms,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ConfigGroup::BlackMark => "black mark",
            ConfigGroup::PaperSave => "paper save",
            ConfigGroup::PrintWidth => "print width mode",
            ConfigGroup::Ethernet => "Ethernet address",
            ConfigGroup::EthernetMac => "Ethernet MAC address",
            ConfigGroup::Alarms => "sound and light alarm",
        }
    }

    /// What is known about the bytes of this group, to show before they are
    /// sent.
    pub fn evidence(self) -> String {
        let source = "The bytes are the ones Rongta's PrinterTool sends.";
        match self.confirmed() {
            Some(confirmed) => format!(
                "{source} {confirmed} Not tested: whether the value stays after the printer is \
                 switched off."
            ),
            None => format!("{source} They are not yet confirmed on the RP332."),
        }
    }

    /// Show this before the values of a group are sent.
    pub const NOTE_OLD_VALUES: &'static str = "The printer cannot report these values back, so \
         note the old values (self-test page) first.";

    /// The printer test that confirmed this group on the RP332, if any. A
    /// confirmed group acted on paper in the same job, also after ESC @, and
    /// its restore frame took. Whether the value survives a power cycle is
    /// not tested for any group.
    fn confirmed(self) -> Option<&'static str> {
        match self {
            ConfigGroup::PaperSave => Some(
                "Confirmed on the RP332: with all five on, the blank lines were \
                 removed and the barcode was much shorter, and all off restored it.",
            ),
            ConfigGroup::PrintWidth => Some(
                "Confirmed on the RP332: 58 mm narrowed the print area and 80 mm \
                 restored the full width.",
            ),
            ConfigGroup::BlackMark
            | ConfigGroup::Ethernet
            | ConfigGroup::EthernetMac
            | ConfigGroup::Alarms => None,
        }
    }

    /// The settings this group sends.
    pub fn ids(self) -> &'static [&'static str] {
        match self {
            ConfigGroup::BlackMark => &[
                "black_mark_length",
                "black_mark_width",
                "black_mark_print_position",
                "black_mark_cut_position",
                "black_mark",
            ],
            ConfigGroup::PaperSave => &[
                "paper_save_top",
                "paper_save_bottom",
                "paper_save_line_interval",
                "paper_save_line_feed",
                "paper_save_barcode",
            ],
            ConfigGroup::PrintWidth => &["print_width_mode"],
            ConfigGroup::Ethernet => &[
                "network_dhcp",
                "network_ip",
                "network_mask",
                "network_gateway",
                "network_duplex",
            ],
            ConfigGroup::EthernetMac => &["network_mac"],
            ConfigGroup::Alarms => &["alarm_beep", "alarm_light"],
        }
    }

    /// What to know before applying, shown with the Apply button.
    pub fn warning(self) -> &'static str {
        match self {
            ConfigGroup::BlackMark => "Rongta's setting manual says to power the printer off and on after enabling black mark. With black mark on and plain receipt paper the printer may feed looking for a mark. Restore: apply again with black mark off.",
            ConfigGroup::PaperSave => "Restore: apply again with all five values off or None (Rongta's own defaults in its tool).",
            ConfigGroup::PrintWidth => "A 58 mm mode on 80 mm paper prints narrow receipts. Windows queues keep printing at their own paper size: set Paper Size to 58 mm in each queue of this printer, or the right side of the page is cut off. Restore: apply again with the old width.",
            ConfigGroup::Ethernet => "A wrong address can make a network printer unreachable over the network (USB keeps working). Applying a static address turns DHCP off first. Restore: apply the old address or DHCP again over USB.",
            ConfigGroup::EthernetMac => "A duplicate MAC address breaks the network for two devices. Restore: apply the old MAC address, printed on the self-test page.",
            ConfigGroup::Alarms => "Restore: apply again with the old values.",
        }
    }
}

impl PrinterSettings {
    /// The configuration frames of `group`, in the order they are sent. Each
    /// frame is one write. Fails when a stored value cannot be encoded.
    pub fn group_frames(&self, group: ConfigGroup) -> Result<Vec<Vec<u8>>, String> {
        use rongta_escpos::rp332;
        let e = |err: rongta_escpos::EscPosError| err.to_string();
        let mm16 = |id: &str| -> Result<u16, String> {
            u16::try_from(self.get_u32(id)).map_err(|_| format!("{id} is too large"))
        };
        let mmi16 = |id: &str| -> Result<i16, String> {
            i16::try_from(self.get_i32(id)).map_err(|_| format!("{id} is too large"))
        };
        let rate = |id: &str| -> Result<u8, String> {
            u8::try_from(self.get_u32(id)).map_err(|_| format!("{id} is too large"))
        };
        let ip = |id: &str| -> Result<[u8; 4], String> {
            self.get_str(id)
                .parse::<std::net::Ipv4Addr>()
                .map(|a| a.octets())
                .map_err(|_| format!("{id} is not an IPv4 address"))
        };
        let frames = match group {
            ConfigGroup::BlackMark => vec![
                rp332::black_mark_length(mm16("black_mark_length")?).map_err(e)?,
                rp332::black_mark_width(mm16("black_mark_width")?).map_err(e)?,
                rp332::black_mark_print_offset(mmi16("black_mark_print_position")?).map_err(e)?,
                rp332::black_mark_cut_offset(mmi16("black_mark_cut_position")?).map_err(e)?,
                rp332::black_mark(self.get_bool("black_mark")),
            ],
            ConfigGroup::PaperSave => vec![rp332::paper_save(&rp332::PaperSave {
                top_blank: self.get_bool("paper_save_top"),
                bottom_blank: self.get_bool("paper_save_bottom"),
                line_interval_rate: rate("paper_save_line_interval")?,
                line_feed_rate: rate("paper_save_line_feed")?,
                barcode_height_rate: rate("paper_save_barcode")?,
            })
            .map_err(e)?],
            ConfigGroup::PrintWidth => {
                let mm = u8::try_from(self.get_u32("print_width_mode"))
                    .map_err(|_| "print_width_mode is too large".to_string())?;
                vec![rp332::print_width_mode(mm).map_err(e)?]
            }
            ConfigGroup::Ethernet => {
                let mut out = Vec::new();
                if self.get_bool("network_dhcp") {
                    out.push(rp332::ethernet_dhcp(true));
                } else {
                    let [a, b] = rp332::ethernet_static(
                        ip("network_ip")?,
                        ip("network_mask")?,
                        ip("network_gateway")?,
                    )
                    .map_err(e)?;
                    out.push(a);
                    out.push(b);
                }
                let duplex = match self.get_u32("network_duplex") {
                    0 => rp332::Duplex::Auto,
                    1 => rp332::Duplex::Full100,
                    2 => rp332::Duplex::Half100,
                    3 => rp332::Duplex::Full10,
                    4 => rp332::Duplex::Half10,
                    other => return Err(format!("network_duplex {other} is not a duplex mode")),
                };
                out.push(rp332::ethernet_duplex(duplex));
                out
            }
            ConfigGroup::EthernetMac => {
                let text = self.get_str("network_mac");
                if text.is_empty() {
                    return Err("no MAC address is set".to_string());
                }
                let mac = parse_mac(text).ok_or_else(|| "network_mac is not a MAC address".to_string())?;
                vec![rp332::ethernet_mac(mac).map_err(e)?]
            }
            ConfigGroup::Alarms => vec![
                rp332::alarm_beep(self.get_bool("alarm_beep")),
                rp332::alarm_light(self.get_bool("alarm_light")),
            ],
        };
        for f in &frames {
            rp332::check_frame(f).map_err(e)?;
        }
        Ok(frames)
    }

    /// What looks wrong in the values of `group` although they can be sent,
    /// to show next to its Apply button. Empty when nothing does.
    pub fn group_hints(&self, group: ConfigGroup) -> Vec<String> {
        let mut hints = Vec::new();
        if group == ConfigGroup::Ethernet && !self.get_bool("network_dhcp") {
            let address = |id: &str| self.get_str(id).parse::<std::net::Ipv4Addr>().ok();
            if let (Some(ip), Some(mask), Some(gateway)) = (
                address("network_ip"),
                address("network_mask"),
                address("network_gateway"),
            ) {
                let subnet = |a: std::net::Ipv4Addr| a.to_bits() & mask.to_bits();
                if gateway == ip {
                    hints.push(format!(
                        "The gateway {gateway} is the printer's own address. Other subnets \
                         cannot reach the printer; use 0.0.0.0 if there is no gateway."
                    ));
                } else if !gateway.is_unspecified() && subnet(gateway) != subnet(ip) {
                    hints.push(format!(
                        "The gateway {gateway} is outside the printer's subnet, so only \
                         devices in that subnet can reach the printer."
                    ));
                }
            }
        }
        hints
    }
}

/// Look up a setting definition by id.
pub fn def(id: &str) -> Option<&'static SettingDef> {
    SETTING_DEFS.iter().find(|d| d.id == id)
}

/// Return true when `id` names a secret setting. Never log secrets or
/// write them to the registry. Use [`PrinterSettings::to_ini_without_secrets`]
/// for shared files.
pub fn is_secret(id: &str) -> bool {
    def(id).is_some_and(SettingDef::is_secret)
}

/// True when `id` names a one-shot action setting (see [`SettingDef::action`]).
pub fn is_action(id: &str) -> bool {
    def(id).is_some_and(|d| d.action)
}

/// All definitions of one section, in table order.
pub fn defs_in(section: Section) -> impl Iterator<Item = &'static SettingDef> {
    SETTING_DEFS.iter().filter(move |d| d.section == section)
}

// ---------------------------------------------------------------------------
// Values
// ---------------------------------------------------------------------------

/// A complete set of printer settings.
#[derive(Clone, PartialEq, Eq)]
pub struct PrinterSettings {
    values: BTreeMap<&'static str, SettingValue>,
}

/// Lists the values, but not those of secret settings, so that a log line or a
/// failed assertion does not reveal the Wi-Fi key.
impl fmt::Debug for PrinterSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut map = f.debug_map();
        for (id, value) in &self.values {
            if is_secret(id) {
                map.entry(id, &self.display(id));
            } else {
                map.entry(id, value);
            }
        }
        map.finish()
    }
}

impl Default for PrinterSettings {
    fn default() -> Self {
        let mut values = BTreeMap::new();
        for def in SETTING_DEFS {
            values.insert(def.id, default_value(def));
        }
        PrinterSettings { values }
    }
}

fn default_value(def: &SettingDef) -> SettingValue {
    match def.kind {
        Kind::Toggle => SettingValue::Bool(matches!(def.default, "on" | "true" | "1")),
        Kind::Text { .. } => SettingValue::Text(def.default.to_string()),
        Kind::Enum(_) | Kind::Number { .. } => {
            SettingValue::Number(def.default.parse().unwrap_or(0))
        }
        Kind::Signed { .. } => SettingValue::Signed(def.default.parse().unwrap_or(0)),
    }
}

impl PrinterSettings {
    /// Start from the defaults.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, id: &str) -> Option<&SettingValue> {
        self.values.get(id)
    }

    pub fn get_u32(&self, id: &str) -> u32 {
        self.get(id).and_then(SettingValue::as_u32).unwrap_or(0)
    }

    /// The value of a number that may be negative ([`Kind::Signed`]).
    pub fn get_i32(&self, id: &str) -> i32 {
        self.get(id).and_then(SettingValue::as_i32).unwrap_or(0)
    }

    pub fn get_bool(&self, id: &str) -> bool {
        self.get(id).map(SettingValue::as_bool).unwrap_or(false)
    }

    pub fn get_str(&self, id: &str) -> &str {
        self.get(id).and_then(SettingValue::as_str).unwrap_or("")
    }

    /// Set a value after checking it against the definition.
    ///
    /// The value is stored in the canonical type of the setting (toggles as
    /// [`SettingValue::Bool`], numbers and enums as [`SettingValue::Number`],
    /// numbers that may be negative as [`SettingValue::Signed`]).
    pub fn set(&mut self, id: &str, value: SettingValue) -> Result<(), String> {
        let def = def(id).ok_or_else(|| format!("unknown setting {id}"))?;
        let value = validate(def, value)?;
        self.values.insert(def.id, value);
        Ok(())
    }

    pub fn set_u32(&mut self, id: &str, value: u32) -> Result<(), String> {
        self.set(id, SettingValue::Number(value))
    }

    pub fn set_bool(&mut self, id: &str, value: bool) -> Result<(), String> {
        self.set(id, SettingValue::Bool(value))
    }

    pub fn set_text(&mut self, id: &str, value: impl Into<String>) -> Result<(), String> {
        self.set(id, SettingValue::Text(value.into()))
    }

    /// Reset every setting to its default.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Pretty label for a value, using the choice table when there is one. A
    /// secret shows only whether it is set.
    pub fn display(&self, id: &str) -> String {
        let Some(value) = self.get(id) else {
            return String::new();
        };
        let Some(def) = def(id) else {
            return value.to_string();
        };
        match def.kind {
            Kind::Enum(choices) => choices
                .iter()
                .find(|c| Some(c.value) == value.as_u32())
                .map(|c| c.label.to_string())
                .unwrap_or_else(|| value.to_string()),
            Kind::Toggle => {
                if value.as_bool() {
                    "On".into()
                } else {
                    "Off".into()
                }
            }
            Kind::Number { unit, .. } | Kind::Signed { unit, .. } => with_unit(value, unit),
            Kind::Text { secret: true, .. } => {
                if value.as_bool() {
                    // One length for every key.
                    "********".into()
                } else {
                    "(not set)".into()
                }
            }
            Kind::Text { .. } => value.to_string(),
        }
    }

    // -- Windows driver -------------------------------------------------

    /// GPD features generated from this configuration.
    ///
    /// Unidrv sends the selected option's command at `DOC_SETUP`, so only
    /// mode settings are included; action settings (cut, feed, buzzer, drawer
    /// kick) are available from [`PrinterSettings::action_gpd_features`].
    pub fn gpd_features(&self) -> Vec<GpdFeature> {
        self.collect_gpd_features(false)
    }

    /// GPD features for the action settings. Their commands must be placed at
    /// the end of a document or job (for example `DOC_FINISH`), never at
    /// `DOC_SETUP`.
    pub fn action_gpd_features(&self) -> Vec<GpdFeature> {
        self.collect_gpd_features(true)
    }

    fn collect_gpd_features(&self, actions: bool) -> Vec<GpdFeature> {
        let mut out = Vec::new();
        for def in SETTING_DEFS {
            if def.gpd == Gpd::Hidden || def.apply != Apply::EscPos || def.action != actions {
                continue;
            }
            let Some(selected) = self.get(def.id).and_then(SettingValue::as_u32) else {
                continue;
            };
            let mut options = Vec::new();
            for value in option_values(def) {
                if let Some(cmd) = escpos_command(def.id, value, self) {
                    options.push(GpdOption {
                        value,
                        label: option_label(def, value),
                        command: cmd,
                    });
                }
            }
            if options.len() < 2 {
                continue;
            }
            out.push(GpdFeature {
                name: def.gpd_feature.to_string(),
                label: def.label.to_string(),
                printer_property: def.gpd == Gpd::PrinterProperty,
                default: selected,
                options,
            });
        }
        out
    }

    // -- ESC/POS --------------------------------------------------------

    /// Encode the profile mode settings in table order. Queue settings and
    /// one-shot actions are excluded. Initializing with `ESC @` would reset
    /// modes that the Windows queue controls.
    pub fn to_escpos(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for def in SETTING_DEFS {
            if def.apply != Apply::EscPos || def.action || def.in_queue() {
                continue;
            }
            let Some(value) = self.get(def.id).and_then(SettingValue::as_u32) else {
                continue;
            };
            if let Some(cmd) = escpos_command(def.id, value, self) {
                out.extend_from_slice(&cmd);
            }
        }
        out
    }

    /// End-of-job action sequence for these settings: feed `feed_mm`,
    /// cut with `cut_mode` when `auto_cut` is on, kick the drawer when
    /// `drawer_kick` is on, then beep as configured by `buzzer`.
    ///
    /// This physically moves paper; callers send it explicitly at the end
    /// of a job, never as part of applying settings. Nothing in this version
    /// calls it outside tests: the GUI, CLI and monitor never send it.
    pub fn action_escpos(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut push = |id: &str| {
            if let Some(cmd) = escpos_command(id, self.get_u32(id), self) {
                out.extend_from_slice(&cmd);
            }
        };
        if self.get_u32("feed_mm") > 0 {
            push("feed_mm");
        }
        if self.get_bool("auto_cut") {
            push("cut_mode");
        }
        push("drawer_kick");
        push("buzzer");
        out
    }

    /// Settings that are stored but cannot be sent as plain ESC/POS.
    pub fn stored_only(&self) -> Vec<&'static str> {
        SETTING_DEFS
            .iter()
            .filter(|d| d.apply != Apply::EscPos)
            .map(|d| d.id)
            .collect()
    }

    /// Serialize as INI, including secret values (for the user's own files).
    pub fn to_ini(&self) -> String {
        ini::encode(self)
    }

    /// Serialize as INI without secret values (for files that are shared or
    /// stored where other users can read them).
    pub fn to_ini_without_secrets(&self) -> String {
        ini::encode_without_secrets(self)
    }

    /// Parse an INI file strictly (see [`ini::decode`]).
    pub fn from_ini(text: &str) -> Result<Self, String> {
        ini::decode(text)
    }

    /// Parse an INI file strictly and return a note for each skipped queue or retired key.
    pub fn from_ini_with_notes(text: &str) -> Result<(Self, Vec<String>), String> {
        ini::decode_with_notes(text)
    }

    /// Load a saved profile, skipping values that cannot be used, with the
    /// problems apart from the notes about keys skipped on purpose (see
    /// [`ini::load`]).
    pub fn load_ini(text: &str) -> ini::Loaded {
        ini::load(text)
    }

    /// Parse an INI file, skipping values that cannot be used; returns one
    /// message per skipped line (see [`ini::decode_lenient`]). Notes and
    /// problems share the list; [`PrinterSettings::load_ini`] separates them.
    pub fn from_ini_lenient(text: &str) -> (Self, Vec<String>) {
        ini::decode_lenient(text)
    }
}

/// `n` followed by its unit, if it has one.
fn with_unit(n: impl fmt::Display, unit: &str) -> String {
    if unit.is_empty() {
        n.to_string()
    } else {
        format!("{n} {unit}")
    }
}

/// `text` from a file or a user for use in a message: at most 60 characters,
/// with control characters escaped so that they cannot act on a terminal.
pub(crate) fn shown(text: &str) -> String {
    const MAX: usize = 60;
    let mut out = String::new();
    for c in text.chars().take(MAX) {
        if matches!(c, '"' | '\'' | '\\') {
            out.push(c);
        } else {
            out.extend(c.escape_debug());
        }
    }
    if text.chars().nth(MAX).is_some() {
        out.push_str("...");
    }
    out
}

/// The options of an enumerated setting, for an error message.
fn choice_list(choices: &[Choice]) -> String {
    let list: Vec<String> = choices
        .iter()
        .map(|c| {
            let value = c.value.to_string();
            if c.label == value {
                value
            } else {
                format!("{value} = {}", c.label)
            }
        })
        .collect();
    list.join(", ")
}

/// A number, optionally followed by the setting's own unit as in the lists
/// (`200 mm`).
fn parse_number<T: std::str::FromStr>(text: &str, unit: &str) -> Option<T> {
    let text = text.trim();
    let split = text.len().checked_sub(unit.len()).filter(|_| !unit.is_empty());
    let number = match split.and_then(|at| text.split_at_checked(at)) {
        Some((number, end)) if end.eq_ignore_ascii_case(unit) => number.trim_end(),
        _ => text,
    };
    number.parse().ok()
}

/// Parse a user supplied value for a setting.
///
/// Enumerated settings accept either the numeric value or the option label
/// (case-insensitive); toggles accept on/off/true/false/yes/no/1/0. Numeric
/// input is trimmed and may end with the setting's unit; text is taken
/// verbatim (leading and trailing spaces are significant in SSIDs and keys).
/// A rejected number or option is reported with the values that are allowed.
pub fn parse_value(id: &str, text: &str) -> Result<SettingValue, String> {
    let def = def(id).ok_or_else(|| format!("unknown setting {id}"))?;
    let value = match def.kind {
        Kind::Text { .. } => SettingValue::Text(text.to_string()),
        Kind::Toggle => match text.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "yes" | "1" => SettingValue::Bool(true),
            "off" | "false" | "no" | "0" => SettingValue::Bool(false),
            _ => return Err(format!("{id} expects on/off")),
        },
        Kind::Number { min, max, unit, .. } => {
            SettingValue::Number(parse_number(text, unit).ok_or_else(|| {
                format!("{id} expects a number from {min} to {}", with_unit(max, unit))
            })?)
        }
        Kind::Signed { min, max, unit, .. } => {
            SettingValue::Signed(parse_number(text, unit).ok_or_else(|| {
                format!("{id} expects a number from {min} to {}", with_unit(max, unit))
            })?)
        }
        Kind::Enum(choices) => {
            let text = text.trim();
            if let Ok(n) = text.parse::<u32>() {
                SettingValue::Number(n)
            } else if let Some(choice) = choices.iter().find(|c| c.label.eq_ignore_ascii_case(text))
            {
                SettingValue::Number(choice.value)
            } else {
                return Err(format!(
                    "{id}: unknown option {}; choose one of {}",
                    shown(text),
                    choice_list(choices)
                ));
            }
        }
    };
    validate(def, value)
}

/// Check `value` against `def` and return it in the canonical type.
fn validate(def: &SettingDef, value: SettingValue) -> Result<SettingValue, String> {
    match def.kind {
        Kind::Toggle => match value {
            SettingValue::Bool(b) => Ok(SettingValue::Bool(b)),
            SettingValue::Number(n) if n <= 1 => Ok(SettingValue::Bool(n == 1)),
            _ => Err(format!("{} expects on/off", def.id)),
        },
        Kind::Enum(choices) => {
            let v = match value {
                SettingValue::Number(n) => n,
                _ => return Err(format!("{} expects a number", def.id)),
            };
            if choices.iter().any(|c| c.value == v) {
                Ok(SettingValue::Number(v))
            } else {
                Err(format!(
                    "{} has no option {v}; choose one of {}",
                    def.id,
                    choice_list(choices)
                ))
            }
        }
        Kind::Number { min, max, unit, .. } => {
            let v = match value {
                SettingValue::Number(n) => n,
                _ => return Err(format!("{} expects a number", def.id)),
            };
            if (min..=max).contains(&v) {
                Ok(SettingValue::Number(v))
            } else {
                Err(format!(
                    "{} must be between {min} and {}",
                    def.id,
                    with_unit(max, unit)
                ))
            }
        }
        Kind::Signed { min, max, unit, .. } => {
            if matches!(value, SettingValue::Bool(_) | SettingValue::Text(_)) {
                return Err(format!("{} expects a number", def.id));
            }
            match value.as_i32().filter(|v| (min..=max).contains(v)) {
                Some(v) => Ok(SettingValue::Signed(v)),
                None => Err(format!(
                    "{} must be between {min} and {}",
                    def.id,
                    with_unit(max, unit)
                )),
            }
        }
        Kind::Text {
            max_len, format, ..
        } => {
            let s = match value {
                SettingValue::Text(s) => s,
                _ => return Err(format!("{} expects text", def.id)),
            };
            validate_text(def.id, &s, max_len, format)?;
            Ok(SettingValue::Text(s))
        }
    }
}

fn validate_text(id: &str, s: &str, max_len: usize, format: TextFormat) -> Result<(), String> {
    if s.len() > max_len {
        return Err(format!("{id} is limited to {max_len} bytes"));
    }
    if s.chars().any(char::is_control) {
        return Err(format!("{id} must not contain control characters"));
    }
    match format {
        TextFormat::Free => Ok(()),
        TextFormat::PrintableAscii => {
            if s.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
                Ok(())
            } else {
                Err(format!("{id} accepts printable ASCII characters only"))
            }
        }
        TextFormat::Ipv4 => s
            .parse::<std::net::Ipv4Addr>()
            .map(|_| ())
            .map_err(|_| format!("{id} must be an IPv4 address such as 192.168.1.100")),
        TextFormat::Mac => {
            if s.is_empty() {
                Ok(())
            } else {
                parse_mac(s).map(|_| ()).ok_or_else(|| {
                    format!("{id} must be a MAC address such as 00-11-22-33-44-55")
                })
            }
        }
    }
}

/// Parse `aa-bb-cc-dd-ee-ff` or `aa:bb:cc:dd:ee:ff` (one separator kind).
pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let sep = if s.contains('-') { '-' } else { ':' };
    let mut out = [0u8; 6];
    let mut parts = s.split(sep);
    for byte in &mut out {
        let p = parts.next()?;
        if p.len() != 2 || !p.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        *byte = u8::from_str_radix(p, 16).ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(out)
}

/// Every selectable value of a setting. Empty for text and for numbers that
/// may be negative ([`Kind::Signed`]).
pub fn option_values(def: &SettingDef) -> Vec<u32> {
    match def.kind {
        Kind::Enum(choices) => choices.iter().map(|c| c.value).collect(),
        Kind::Toggle => vec![0, 1],
        Kind::Number { min, max, step, .. } => {
            let mut values = Vec::new();
            let mut v = Some(min);
            while let Some(current) = v.filter(|v| *v <= max) {
                values.push(current);
                v = current.checked_add(step.max(1));
            }
            values
        }
        Kind::Signed { .. } | Kind::Text { .. } => Vec::new(),
    }
}

pub fn option_label(def: &SettingDef, value: u32) -> String {
    match def.kind {
        Kind::Enum(choices) => choices
            .iter()
            .find(|c| c.value == value)
            .map(|c| c.label.to_string())
            .unwrap_or_else(|| value.to_string()),
        Kind::Toggle => {
            if value != 0 {
                "On".into()
            } else {
                "Off".into()
            }
        }
        Kind::Number { .. } if def.id == "feed_mm" && value == 0 => "None".into(),
        Kind::Number { unit, .. } | Kind::Signed { unit, .. } => with_unit(value, unit),
        Kind::Text { .. } => String::new(),
    }
}

// ---------------------------------------------------------------------------
// ESC/POS encoding
// ---------------------------------------------------------------------------

/// Dots per inch the plain ESC/POS commands of this crate assume (the
/// 203 dpi models). The GPD generator passes each driver variant's own dpi
/// to [`feed_mm_to_dots`].
pub const DEFAULT_DPI: u32 = 203;

/// `mm` millimetres in printer dots at `dpi`, rounded to the nearest dot
/// (half up).
pub fn feed_mm_to_dots(mm: u32, dpi: u32) -> u32 {
    let tenth_dots = u128::from(mm) * u128::from(dpi) * 10;
    u32::try_from((tenth_dots + 127) / 254).unwrap_or(u32::MAX)
}

/// ESC J n commands that feed exactly `dots` dots: one command per 255
/// dots or less, nothing for 0.
pub fn feed_command(dots: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut left = dots;
    while left > 0 {
        let n = left.min(255);
        out.extend_from_slice(&[0x1B, 0x4A, n as u8]);
        left -= n;
    }
    out
}

/// Dots across the print area of a paper roll at [`DEFAULT_DPI`], `None` for
/// a width that is not a `paper_width` option. For
/// [`rongta_escpos::SymbolWidth::fits`].
pub fn paper_width_dots(mm: u32) -> Option<u16> {
    match mm {
        58 => Some(384),
        76 => Some(512),
        80 => Some(576),
        _ => None,
    }
}

/// ESC/POS command bytes for one setting value, if the setting is printable.
///
/// `current` supplies the other settings for commands that carry more than
/// one value.
///
/// Returns `None` for unknown settings, settings without a command and values
/// that the setting's definition does not allow.
pub fn escpos_command(id: &str, value: u32, current: &PrinterSettings) -> Option<Vec<u8>> {
    let def = def(id)?;
    validate(def, SettingValue::Number(value)).ok()?;
    let mut out = Vec::new();
    match id {
        "paper_width" => {
            let dots = paper_width_dots(value)?;
            out.extend_from_slice(&[0x1D, 0x57, (dots & 0xFF) as u8, (dots >> 8) as u8]);
        }
        "code_page" => out.extend_from_slice(&[0x1B, 0x74, value as u8]),
        "font" => out.extend_from_slice(&[0x1B, 0x4D, value as u8]),
        "chinese_mode" => {
            if value != 0 {
                out.extend_from_slice(&[0x1C, 0x26]);
            } else {
                out.extend_from_slice(&[0x1C, 0x2E]);
            }
        }
        "feed_mm" => out.extend_from_slice(&feed_command(feed_mm_to_dots(value, DEFAULT_DPI))),
        "left_margin" => {
            out.extend_from_slice(&[0x1D, 0x4C, (value & 0xFF) as u8, (value >> 8) as u8])
        }
        "cut_mode" => out.extend_from_slice(&[0x1D, 0x56, u8::from(value != 0)]),
        "buzzer" => {
            // 0 = off: no command at all rather than "beep 0 times".
            // Rongta documents a duration of 1 to 9 (units of 50 or 100 ms), so
            // 50 and 120 are out of range. They stay because the installed
            // driver file holds the same bytes (see SETTING_DEFS). Programs
            // that beep directly use `rongta_escpos::EscPos::beep`.
            let (times, duration) = match value {
                0 => return Some(out),
                1 => (1, 50),
                _ => (3, 120),
            };
            out.extend_from_slice(&[0x1B, 0x42, times, duration]);
        }
        "drawer_kick" => {
            if value != 0 {
                out.extend_from_slice(&[0x1B, 0x70, 0x00, 0x19, 0xFF]);
            }
        }
        "panel_buttons" => out.extend_from_slice(&[0x1B, 0x63, 0x35, u8::from(value == 0)]),
        "alignment" => out.extend_from_slice(&[0x1B, 0x61, value as u8]),
        "inverse" => out.extend_from_slice(&[0x1D, 0x42, u8::from(value != 0)]),
        _ => return None,
    }
    let _ = current;
    Some(out)
}

// ---------------------------------------------------------------------------
// GPD description
// ---------------------------------------------------------------------------

/// One option of a generated GPD feature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpdOption {
    pub value: u32,
    pub label: String,
    /// ESC/POS bytes sent by Unidrv when this option is selected.
    pub command: Vec<u8>,
}

/// A feature to be written into the driver's GPD file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpdFeature {
    pub name: String,
    pub label: String,
    pub printer_property: bool,
    pub default: u32,
    pub options: Vec<GpdOption>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_groups_cover_every_config_setting_once() {
        let mut seen = std::collections::HashSet::new();
        for g in ConfigGroup::ALL {
            for id in g.ids() {
                let d = def(id).unwrap_or_else(|| panic!("{id} has no definition"));
                assert_eq!(d.apply, Apply::Config, "{id}");
                assert_eq!(d.gpd, Gpd::Hidden, "{id}");
                assert!(seen.insert(*id), "{id} is in two groups");
            }
        }
        for d in SETTING_DEFS.iter().filter(|d| d.apply == Apply::Config) {
            assert!(seen.contains(d.id), "{} is in no group", d.id);
        }
    }

    #[test]
    fn unsupported_settings_are_never_sent() {
        let ids: Vec<&str> = SETTING_DEFS
            .iter()
            .filter(|d| d.apply == Apply::Unsupported)
            .map(|d| d.id)
            .collect();
        assert_eq!(
            ids,
            [
                "density",
                "speed",
                "print_mode",
                "paper_save",
                "heat_time",
                "heat_interval",
                "network_port",
                "wifi_mode",
                "wifi_ssid",
                "wifi_key"
            ]
        );
        let s = PrinterSettings::default();
        for id in &ids {
            assert_eq!(escpos_command(id, s.get_u32(id), &s), None, "{id}");
            assert_eq!(def(id).unwrap().gpd, Gpd::Hidden, "{id}");
        }
        // No GS ( K (Epson density/speed) anywhere in the mode stream.
        let bytes = s.to_escpos();
        assert!(!bytes.windows(3).any(|w| w == [0x1D, 0x28, 0x4B]), "{bytes:02X?}");
        for f in s.gpd_features().iter().chain(s.action_gpd_features().iter()) {
            assert!(f.name != "PrintDensity" && f.name != "PrintSpeed", "{}", f.name);
        }
    }

    #[test]
    fn only_the_groups_tested_on_paper_are_confirmed() {
        let confirmed: Vec<ConfigGroup> = ConfigGroup::ALL
            .into_iter()
            .filter(|g| g.confirmed().is_some())
            .collect();
        assert_eq!(confirmed, [ConfigGroup::PaperSave, ConfigGroup::PrintWidth]);
    }

    #[test]
    fn group_frames_exact_bytes_for_defaults() {
        let s = PrinterSettings::default();
        assert_eq!(
            s.group_frames(ConfigGroup::BlackMark).unwrap(),
            vec![
                vec![0x1F, 0x1B, 0x1F, 0x81, 0x04, 0x05, 0x06, 0x06, 0x40],
                vec![0x1F, 0x1B, 0x1F, 0x82, 0x04, 0x05, 0x06, 0x00, 0xA0],
                vec![0x1D, 0x28, 0x46, 0x04, 0x00, 0x01, 0x00, 0x00, 0x50],
                vec![0x1D, 0x28, 0x46, 0x04, 0x00, 0x02, 0x00, 0x00, 0x50],
                vec![0x1F, 0x1B, 0x1F, 0x80, 0x04, 0x05, 0x06, 0x66],
            ]
        );
        assert_eq!(
            s.group_frames(ConfigGroup::PaperSave).unwrap(),
            vec![vec![
                0x1D, 0x28, 0x45, 0x10, 0x00, 0x05, 0x65, 0, 0, 0x66, 0, 0, 0x67, 0, 0, 0x68, 0, 0,
                0x69, 0, 0, 0x1D, 0x28, 0x45, 0x04, 0x00, 0x02, 0x4F, 0x55, 0x54
            ]]
        );
        assert_eq!(
            s.group_frames(ConfigGroup::PrintWidth).unwrap(),
            vec![vec![0x1F, 0x1B, 0x1F, 0xA4, 0x01, 0x02, 0x03, 0x11, 0x12, 0x13, 0x55]]
        );
        assert_eq!(
            s.group_frames(ConfigGroup::Ethernet).unwrap(),
            vec![vec![0x1F, 0x62, 0x44, 0x01], vec![0x1F, 0x70, 0, 0, 0]]
        );
        assert!(s.group_frames(ConfigGroup::EthernetMac).is_err());
        assert_eq!(
            s.group_frames(ConfigGroup::Alarms).unwrap(),
            vec![vec![0x1F, 0x1B, 0x1F, 0x19, 0x02, 0x00], vec![0x1F, 0x1B, 0x1F, 0x19, 0x03, 0x00]]
        );
    }

    #[test]
    fn black_mark_positions_may_be_negative() {
        let mut s = PrinterSettings::default();
        s.set("black_mark_cut_position", SettingValue::Signed(-5)).unwrap();
        s.set("black_mark_print_position", parse_value("black_mark_print_position", "-100 mm").unwrap())
            .unwrap();
        let frames = s.group_frames(ConfigGroup::BlackMark).unwrap();
        // -100 mm = -800 dots = 0xFCE0 and -5 mm = -40 dots = 0xFFD8.
        assert_eq!(frames[2], [0x1D, 0x28, 0x46, 0x04, 0x00, 0x01, 0x00, 0xFC, 0xE0]);
        assert_eq!(frames[3], [0x1D, 0x28, 0x46, 0x04, 0x00, 0x02, 0x00, 0xFF, 0xD8]);
        assert_eq!(s.display("black_mark_cut_position"), "-5 mm");
        assert_eq!((s.get_i32("black_mark_cut_position"), s.get_u32("black_mark_cut_position")), (-5, 0));
        // Unsigned callers keep working.
        s.set_u32("black_mark_cut_position", 7).unwrap();
        assert_eq!(s.get("black_mark_cut_position"), Some(&SettingValue::Signed(7)));
        assert_eq!(s.get_u32("black_mark_cut_position"), 7);
        for bad in [SettingValue::Signed(-101), SettingValue::Signed(101), SettingValue::Number(u32::MAX), SettingValue::Bool(true)] {
            assert!(s.set("black_mark_cut_position", bad.clone()).is_err(), "{bad:?}");
        }
        assert!(parse_value("black_mark_length", "-1").is_err());
    }

    #[test]
    fn a_gateway_outside_the_subnet_is_a_hint_and_not_an_error() {
        let mut s = PrinterSettings::default();
        assert!(s.group_hints(ConfigGroup::Ethernet).is_empty(), "DHCP is on");
        s.set_bool("network_dhcp", false).unwrap();
        for (gateway, hint) in [
            ("192.168.1.1", None),
            ("0.0.0.0", None),
            ("10.0.0.1", Some("outside the printer's subnet")),
            ("192.168.1.100", Some("own address")),
        ] {
            s.set_text("network_gateway", gateway).unwrap();
            assert!(s.group_frames(ConfigGroup::Ethernet).is_ok(), "{gateway}");
            let hints = s.group_hints(ConfigGroup::Ethernet);
            assert_eq!(hints.len(), usize::from(hint.is_some()), "{hints:?}");
            assert!(hint.is_none_or(|h| hints[0].contains(h)), "{hints:?}");
        }
        s.set_text("network_gateway", "255.255.255.255").unwrap();
        assert!(s.group_frames(ConfigGroup::Ethernet).is_err());
        s.set_text("network_gateway", "192.168.1.1").unwrap();
        s.set_text("network_ip", "192.168.1.255").unwrap();
        assert!(s.group_frames(ConfigGroup::Ethernet).is_err());
    }

    #[test]
    fn secrets_are_masked_and_an_empty_one_is_visible() {
        let mut s = PrinterSettings::default();
        assert_eq!(s.display("wifi_key"), "(not set)");
        s.set_text("wifi_key", "hunter22").unwrap();
        assert_eq!(s.display("wifi_key"), "********");
        s.set_text("wifi_ssid", "shop").unwrap();
        let debug = format!("{s:?}");
        assert!(!debug.contains("hunter22"), "{debug}");
        assert!(debug.contains("shop") && debug.contains("density"), "{debug}");
        s.set_text("wifi_key", "").unwrap();
        assert_eq!(s.display("wifi_key"), "(not set)");
    }

    #[test]
    fn rejected_values_name_the_allowed_ones() {
        let error = |id, text| parse_value(id, text).unwrap_err();
        assert_eq!(
            error("print_width_mode", "76"),
            "print_width_mode has no option 76; choose one of 80 = 80 mm, 58 = 58 mm"
        );
        assert_eq!(
            error("paper_save_barcode", "half"),
            "paper_save_barcode: unknown option half; choose one of 0 = None, 1 = 25%, 2 = 50%, 3 = 75%"
        );
        assert!(error("serial_baud", "4800").ends_with("choose one of 9600, 19200, 38400, 57600, 115200"));
        assert_eq!(error("density", "x"), "density expects a number from 0 to 15");
        assert_eq!(error("density", "16"), "density must be between 0 and 15");
        assert_eq!(error("black_mark_length", "2000"), "black_mark_length must be between 0 and 1000 mm");
        assert_eq!(error("black_mark_cut_position", "-200"), "black_mark_cut_position must be between -100 and 100 mm");
    }

    #[test]
    fn displayed_numbers_and_options_parse_back() {
        let s = PrinterSettings::default();
        for def in SETTING_DEFS.iter().filter(|d| !matches!(d.kind, Kind::Text { .. })) {
            let shown = s.display(def.id);
            assert_eq!(parse_value(def.id, &shown).as_ref(), Ok(s.get(def.id).unwrap()), "{shown}");
        }
        assert_eq!(parse_value("black_mark_length", "150MM"), Ok(SettingValue::Number(150)));
        // Only the setting's own unit, once and after a number.
        for bad in ["mm", "15 cm", "15 mm mm", "15 m", "1\u{e9}"] {
            assert!(parse_value("black_mark_length", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn queue_option_names_keep_their_meaning() {
        // Print tickets, printer properties and scripts select an option by
        // the feature name and "V" plus the value. Add options here; never
        // change what a name sends.
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let settings = PrinterSettings::default();
        let mut got = String::new();
        for feature in settings.gpd_features().iter().chain(&settings.action_gpd_features()) {
            got.push_str(&feature.name);
            for option in &feature.options {
                got.push_str(&format!(" V{}={}", option.value, hex(&option.command)));
            }
            got.push('\n');
        }
        // Dots of 0 to 30 mm at 203 dpi, and margins in steps of 8 dots.
        let feed: String = (0..=30u32)
            .map(|mm| match (mm * 203 * 10 + 127) / 254 {
                0 => " V0=".to_string(),
                dots => format!(" V{mm}=1B4A{dots:02X}"),
            })
            .collect();
        let margin: String = (0..32).map(|i| format!(" V{0}=1D4C{0:02X}00", i * 8)).collect();
        let want = [
            "PaperWidth V58=1D578001 V76=1D570002 V80=1D574002",
            "CodePage V0=1B7400 V1=1B7401 V2=1B7402 V3=1B7403 V4=1B7404 V5=1B7405 V16=1B7410 \
             V17=1B7411 V18=1B7412 V19=1B7413 V255=1B74FF",
            "Font V0=1B4D00 V1=1B4D01",
            "ChineseMode V0=1C2E V1=1C26",
            &format!("LeftMargin{margin}"),
            "PanelButtons V0=1B633501 V1=1B633500",
            "Alignment V0=1B6100 V1=1B6101 V2=1B6102",
            "Inverse V0=1D4200 V1=1D4201",
            &format!("FeedAfterPrint{feed}"),
            "CutMode V0=1D5600 V1=1D5601",
            "Buzzer V0= V1=1B420132 V2=1B420378",
            "CashDrawer V0= V1=1B700019FF",
        ];
        assert_eq!(got.lines().collect::<Vec<_>>(), want);
    }

    #[test]
    fn group_frames_follow_the_stored_values() {
        let mut s = PrinterSettings::default();
        s.set("network_dhcp", SettingValue::Bool(false)).unwrap();
        s.set_text("network_ip", "10.1.2.3").unwrap();
        s.set_text("network_mask", "255.255.0.0").unwrap();
        s.set_text("network_gateway", "10.1.0.1").unwrap();
        s.set_u32("network_duplex", 2).unwrap();
        assert_eq!(
            s.group_frames(ConfigGroup::Ethernet).unwrap(),
            vec![
                vec![0x1F, 0x62, 0x44, 0x00],
                vec![
                    0x1F, 0x69, 10, 1, 2, 3, 0x1F, 0x25, 0x00, 255, 255, 0, 0, 0x1F, 0x25, 0x01,
                    10, 1, 0, 1
                ],
                vec![0x1F, 0x70, 1, 1, 0],
            ]
        );
        s.set_text("network_ip", "127.0.0.1").unwrap();
        assert!(s.group_frames(ConfigGroup::Ethernet).is_err());
        s.set_text("network_mac", "02-11-22-33-44-55").unwrap();
        assert_eq!(
            s.group_frames(ConfigGroup::EthernetMac).unwrap(),
            vec![vec![0x1F, 0x6D, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55]]
        );
        s.set_text("network_mac", "01:00:5e:00:00:01").unwrap();
        assert!(s.group_frames(ConfigGroup::EthernetMac).is_err());
        assert!(s.set_text("network_mac", "02-11-22-33-44").is_err());
        assert!(s.set_text("network_mac", "02-11-22-33-44-55-66").is_err());
        assert!(s.set_text("network_mac", "02-11:22-33-44-55").is_err());
        assert!(s.set_text("network_mac", "0g-11-22-33-44-55").is_err());
        s.set("black_mark", SettingValue::Bool(true)).unwrap();
        s.set_u32("black_mark_length", 1000).unwrap();
        let bm = s.group_frames(ConfigGroup::BlackMark).unwrap();
        assert_eq!(bm[0], [0x1F, 0x1B, 0x1F, 0x81, 0x04, 0x05, 0x06, 0x1F, 0x40]);
        assert_eq!(bm[4], [0x1F, 0x1B, 0x1F, 0x80, 0x04, 0x05, 0x06, 0x44]);
        s.set_u32("print_width_mode", 58).unwrap();
        assert_eq!(
            s.group_frames(ConfigGroup::PrintWidth).unwrap()[0][10],
            0x33
        );
        assert!(s.set_u32("print_width_mode", 76).is_err());
        s.set_u32("paper_save_line_feed", 3).unwrap();
        assert!(s.set_u32("paper_save_line_feed", 4).is_err());
        assert_eq!(s.group_frames(ConfigGroup::PaperSave).unwrap()[0][16], 3);
        for g in ConfigGroup::ALL {
            if let Ok(frames) = s.group_frames(g) {
                for f in frames {
                    assert!(!f.starts_with(&[0x1F, 0x77]), "{g:?} {f:02X?}");
                }
            }
        }
    }

    #[test]
    fn table_ids_are_unique_and_defaults_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for def in SETTING_DEFS {
            assert!(seen.insert(def.id), "duplicate setting {}", def.id);
            validate(def, default_value(def)).unwrap_or_else(|e| panic!("{e}"));
            if def.gpd != Gpd::Hidden {
                assert!(
                    !def.gpd_feature.is_empty(),
                    "{} needs a GPD feature",
                    def.id
                );
            }
        }
    }

    #[test]
    fn round_trip_ini() {
        let mut settings = PrinterSettings::default();
        settings.set_u32("density", 12).unwrap();
        settings.set_text("wifi_ssid", "receipts").unwrap();
        settings.set_bool("alarm_beep", true).unwrap();
        let text = settings.to_ini();
        let back = PrinterSettings::from_ini(&text).unwrap();
        assert_eq!(settings, back);
    }

    /// The driver file holds these commands, so a wrong one moves every
    /// document of a queue.
    #[test]
    fn the_left_margin_is_sent_in_dots() {
        for (dots, low) in [(0, 0), (8, 8), (255, 0xFF)] {
            assert_eq!(
                escpos_command("left_margin", dots, &PrinterSettings::default()),
                Some(vec![0x1D, 0x4C, low, 0])
            );
        }
    }

    /// These constants group the 11 queue settings by store.
    const TICKET_IDS: [&str; 9] = [
        "code_page",
        "font",
        "chinese_mode",
        "feed_mm",
        "left_margin",
        "cut_mode",
        "buzzer",
        "alignment",
        "inverse",
    ];
    const PRINTER_PROPERTY_IDS: [&str; 2] = ["drawer_kick", "panel_buttons"];

    #[test]
    fn exactly_the_eleven_settings_live_in_the_queue() {
        let mut want: Vec<&str> = TICKET_IDS.iter().chain(&PRINTER_PROPERTY_IDS).copied().collect();
        want.sort_unstable();
        let mut got: Vec<&str> = queue_defs().map(|d| d.id).collect();
        got.sort_unstable();
        assert_eq!(got, want);
        for id in TICKET_IDS {
            assert_eq!(def(id).unwrap().queue_store(), Some(QueueStore::PrintTicket), "{id}");
        }
        for id in PRINTER_PROPERTY_IDS {
            assert_eq!(def(id).unwrap().queue_store(), Some(QueueStore::PrinterProperty), "{id}");
        }
        // The two exceptions to "has a GPD feature".
        assert!(!in_queue("paper_width"));
        assert_eq!(def("paper_width").unwrap().queue_store(), None);
        assert_eq!(def("cut_mode").unwrap().queue_feature(), Some("PaperCut"));
        assert_eq!(def("drawer_kick").unwrap().queue_feature(), Some("CashDrawer"));
        assert_eq!(def("panel_buttons").unwrap().queue_feature(), Some("PanelButtons"));
        assert!(!in_queue("density") && !in_queue("auto_cut") && !in_queue("no_such_setting"));
        // Queue feature names are unique, so a ticket feature maps back to
        // exactly one setting.
        let mut names: Vec<&str> = queue_defs().filter_map(SettingDef::queue_feature).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 11);
    }

    #[test]
    fn queue_settings_are_never_stored_outside_the_queue() {
        let mut settings = PrinterSettings::default();
        settings.set_u32("code_page", 16).unwrap();
        settings.set_bool("panel_buttons", false).unwrap();
        settings.set_u32("feed_mm", 4).unwrap();
        for text in [settings.to_ini(), settings.to_ini_without_secrets()] {
            for def in queue_defs() {
                assert!(!text.contains(&format!("\n{}=", def.id)), "{}\n{text}", def.id);
            }
        }
        for key in ["feed_lines", "line_spacing", "code_page", "drawer_kick", "wifi_key"] {
            assert!(is_unstored_key(key), "{key}");
        }
        for key in ["density", "auto_cut", "paper_width", "wifi_ssid", "no_such_setting"] {
            assert!(!is_unstored_key(key), "{key}");
        }
    }

    #[test]
    fn rejects_out_of_range_values() {
        let mut settings = PrinterSettings::default();
        assert!(settings.set_u32("density", 99).is_err());
        assert!(settings.set_u32("paper_width", 81).is_err());
        assert!(settings.set_text("network_ip", "x".repeat(40)).is_err());
    }

    #[test]
    fn density_has_no_command_on_the_rp332() {
        // Rongta never sends GS ( K: density is part of its base write only.
        let settings = PrinterSettings::default();
        assert_eq!(escpos_command("density", 8, &settings), None);
        assert_eq!(escpos_command("speed", 0, &settings), None);
    }

    #[test]
    fn gpd_features_cover_every_printable_setting() {
        let settings = PrinterSettings::default();
        let features = settings.gpd_features();
        let actions = settings.action_gpd_features();
        for def in SETTING_DEFS {
            if def.apply == Apply::EscPos && def.gpd != Gpd::Hidden {
                let (wanted, other) = if def.action {
                    (&actions, &features)
                } else {
                    (&features, &actions)
                };
                assert!(
                    wanted.iter().any(|f| f.name == def.gpd_feature),
                    "missing GPD feature for {}",
                    def.id
                );
                assert!(
                    !other.iter().any(|f| f.name == def.gpd_feature),
                    "{} listed in the wrong GPD feature set",
                    def.id
                );
            }
        }
    }

    /// Byte sequences of the one-shot action commands.
    fn contains_action_command(bytes: &[u8]) -> bool {
        bytes.windows(2).any(|w| {
            w == [0x1B, 0x64] // ESC d (feed lines)
                || w == [0x1B, 0x4A] // ESC J (feed dots)
                || w == [0x1D, 0x56] // GS V (cut)
                || w == [0x1B, 0x42] // ESC B (buzzer)
                || w == [0x1B, 0x70] // ESC p (drawer)
        })
    }

    #[test]
    fn doc_setup_features_and_apply_stream_contain_no_actions() {
        let mut settings = PrinterSettings::default();
        settings.set_bool("drawer_kick", true).unwrap();
        settings.set_u32("buzzer", 2).unwrap();
        settings.set_u32("feed_mm", 5).unwrap();
        for feature in settings.gpd_features() {
            for option in &feature.options {
                assert!(
                    !contains_action_command(&option.command),
                    "{} sends an action at DOC_SETUP",
                    feature.name
                );
            }
        }
        assert!(!contains_action_command(&settings.to_escpos()));
        for id in ["cut_mode", "feed_mm", "buzzer", "drawer_kick"] {
            assert!(is_action(id), "{id}");
        }
        assert!(!is_action("density"));
    }

    #[test]
    fn action_stream_follows_settings() {
        let mut settings = PrinterSettings::default();
        // defaults: feed 11 mm (88 dots at 203 dpi), partial cut, auto cut
        // on, no drawer, no buzzer
        assert_eq!(settings.action_escpos(), vec![0x1B, 0x4A, 88, 0x1D, 0x56, 1]);
        settings.set_bool("auto_cut", false).unwrap();
        settings.set_u32("feed_mm", 0).unwrap();
        assert!(settings.action_escpos().is_empty());
        settings.set_bool("drawer_kick", true).unwrap();
        settings.set_u32("buzzer", 1).unwrap();
        assert_eq!(
            settings.action_escpos(),
            vec![0x1B, 0x70, 0x00, 0x19, 0xFF, 0x1B, 0x42, 1, 50]
        );
    }

    #[test]
    fn feed_is_exact_and_split_at_255_dots() {
        assert_eq!(feed_mm_to_dots(0, 203), 0);
        assert_eq!(feed_mm_to_dots(1, 203), 8); // 7.99
        assert_eq!(feed_mm_to_dots(11, 203), 88); // 87.91
        assert_eq!(feed_mm_to_dots(30, 203), 240); // 239.76
        assert_eq!(feed_mm_to_dots(30, 180), 213); // 212.60
        assert_eq!(feed_mm_to_dots(u32::MAX, u32::MAX), u32::MAX);
        assert!(feed_command(0).is_empty());
        assert_eq!(feed_command(255), vec![0x1B, 0x4A, 255]);
        assert_eq!(feed_command(256), vec![0x1B, 0x4A, 255, 0x1B, 0x4A, 1]);
        assert_eq!(feed_command(600), vec![0x1B, 0x4A, 255, 0x1B, 0x4A, 255, 0x1B, 0x4A, 90]);
        let s = PrinterSettings::default();
        for mm in 0..=30u32 {
            let bytes = escpos_command("feed_mm", mm, &s).unwrap();
            assert_eq!(bytes, feed_command(feed_mm_to_dots(mm, DEFAULT_DPI)), "{mm} mm");
            assert!(!bytes.windows(2).any(|w| w == [0x1B, 0x64] || w == [0x1B, 0x33]));
        }
        let d = def("feed_mm").unwrap();
        assert_eq!(option_values(d), (0..=30).collect::<Vec<u32>>());
        assert_eq!(option_label(d, 0), "None");
        assert_eq!(option_label(d, 7), "7 mm");
        assert!(def("feed_lines").is_none() && def("line_spacing").is_none());
    }

    #[test]
    fn shared_ini_excludes_secret_keys_and_values() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_key", "hunter22").unwrap();
        assert!(is_secret("wifi_key"));
        assert!(!is_secret("wifi_ssid"));
        assert!(!is_secret("no_such_setting"));
        settings.set_text("wifi_ssid", "receipts").unwrap();
        let shared = settings.to_ini_without_secrets();
        assert!(shared.contains("wifi_ssid=receipts"));
        assert!(!shared.contains("wifi_key"));
        assert!(!shared.contains("hunter22"));
        assert!(settings.to_ini().contains("wifi_key=hunter22"));
    }

    #[test]
    fn text_settings_are_validated() {
        let mut s = PrinterSettings::default();
        assert!(s.set_text("network_ip", "abc").is_err());
        assert!(s.set_text("network_ip", "1.2.3.4\0junk").is_err());
        assert!(s.set_text("network_ip", "1.2.3.256").is_err());
        assert!(s.set_text("network_ip", "").is_err());
        s.set_text("network_ip", "10.0.0.7").unwrap();
        s.set_text("network_mask", "255.255.0.0").unwrap();
        assert!(s.set_text("wifi_ssid", "shop\nfloor").is_err());
        assert!(s.set_text("wifi_ssid", "caf\u{e9}").is_ok());
        // 32-byte limit is in bytes, not characters
        assert!(s.set_text("wifi_ssid", "\u{e9}".repeat(17)).is_err());
        assert!(s.set_text("wifi_key", "p\u{e4}ss word").is_err());
        assert!(s.set_text("wifi_key", " pass word ").is_ok());
        assert!(s.set_text("wifi_key", "\u{7f}").is_err());
    }

    #[test]
    fn values_are_stored_canonically() {
        let mut s = PrinterSettings::default();
        s.set("alarm_beep", SettingValue::Number(1)).unwrap();
        assert_eq!(s.get("alarm_beep"), Some(&SettingValue::Bool(true)));
        assert!(s.set("density", SettingValue::Bool(true)).is_err());
        assert_eq!(PrinterSettings::from_ini(&s.to_ini()).unwrap(), s);
    }

    #[test]
    fn escpos_command_rejects_out_of_range_values() {
        let s = PrinterSettings::default();
        assert!(escpos_command("feed_mm", 31, &s).is_none());
        assert!(escpos_command("feed_lines", 3, &s).is_none());
        assert!(escpos_command("line_spacing", 30, &s).is_none());
        assert!(escpos_command("density", 16, &s).is_none());
        assert!(escpos_command("unknown", 0, &s).is_none());
        assert_eq!(escpos_command("buzzer", 0, &s), Some(Vec::new()));
    }

    #[test]
    fn option_values_do_not_overflow() {
        let d = SettingDef {
            kind: Kind::Number {
                min: u32::MAX - 2,
                max: u32::MAX,
                step: 2,
                unit: "",
            },
            ..*def("density").unwrap()
        };
        assert_eq!(option_values(&d), vec![u32::MAX - 2, u32::MAX]);
    }

    #[test]
    fn parse_value_keeps_text_verbatim() {
        assert_eq!(
            parse_value("wifi_ssid", " my shop ").unwrap(),
            SettingValue::Text(" my shop ".into())
        );
        assert_eq!(
            parse_value("density", " 4 ").unwrap(),
            SettingValue::Number(4)
        );
        assert!(parse_value("inverse", "enable").is_err());
    }

    #[test]
    fn apply_stream_contains_only_profile_modes() {
        let mut settings = PrinterSettings::default();
        settings.set_u32("paper_width", 58).unwrap();
        settings.set_u32("density", 4).unwrap();
        settings.set_u32("code_page", 16).unwrap();
        assert_eq!(settings.to_escpos(), [0x1D, 0x57, 0x80, 0x01]);
    }

    #[test]
    fn parses_user_values() {
        assert_eq!(
            parse_value("density", "12").unwrap(),
            SettingValue::Number(12)
        );
        assert_eq!(
            parse_value("paper_width", "58 mm (384 dots)").unwrap(),
            SettingValue::Number(58)
        );
        assert_eq!(
            parse_value("chinese_mode", "off").unwrap(),
            SettingValue::Bool(false)
        );
        assert_eq!(
            parse_value("wifi_ssid", "shop").unwrap(),
            SettingValue::Text("shop".into())
        );
        assert!(parse_value("density", "99").is_err());
        assert!(parse_value("speed", "warp").is_err());
    }

    #[test]
    fn display_uses_choice_labels() {
        let settings = PrinterSettings::default();
        assert_eq!(settings.display("paper_width"), "80 mm (576 dots)");
        assert_eq!(settings.display("chinese_mode"), "On");
        assert_eq!(settings.display("density"), "8");
    }
}
