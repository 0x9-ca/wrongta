//! Printer settings shared by the GUI, the CLI and the Windows driver.
//!
//! The original `PrinterTool.exe` configured a printer through a set of
//! dialogs and then pushed ESC/POS commands through `ToolUseDll.dll`. This
//! crate describes those settings once, as data:
//!
//! * the GUI renders every setting from [`SETTING_DEFS`],
//! * [`PrinterSettings::to_escpos`] turns them into printer commands,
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

    pub fn from_key(key: &str) -> Option<Self> {
        Section::ALL.into_iter().find(|s| s.key() == key)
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
    /// Free text (network names, keys, ...).
    ///
    /// `max_len` is in UTF-8 bytes. Secret values are never written to the
    /// registry (see [`PrinterSettings::port_values`]).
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
    /// Has an ESC/POS encoding. Mode settings are sent by
    /// [`PrinterSettings::to_escpos`]; one-shot physical actions
    /// ([`SettingDef::action`]) only by [`PrinterSettings::action_escpos`].
    EscPos,
    /// Part of a command that needs more than one setting (handled together).
    Composite,
    /// Stored only (INI profile and port registry). There is no ESC/POS
    /// encoder for these settings, so nothing in this version sends them to
    /// the printer. (`auto_cut` gates the cut in
    /// [`PrinterSettings::action_escpos`] and the GPD's default cut option,
    /// but `action_escpos` has no caller outside tests in this version and
    /// the GPD is generated from the built-in defaults, so a stored
    /// `auto_cut` value has no effect.)
    Stored,
}

/// A value of one setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingValue {
    Number(u32),
    Bool(bool),
    Text(String),
}

impl SettingValue {
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            SettingValue::Number(n) => Some(*n),
            SettingValue::Bool(b) => Some(u32::from(*b)),
            SettingValue::Text(_) => None,
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            SettingValue::Bool(b) => *b,
            SettingValue::Number(n) => *n != 0,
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

pub const SETTING_DEFS: &[SettingDef] = &[
    // Base --------------------------------------------------------------
    def!(
        "density",
        Base,
        "Print density",
        "Thermal head energy, 0 (lightest) to 15 (darkest).",
        Kind::Number {
            min: 0,
            max: 15,
            step: 1,
            unit: ""
        },
        "8",
        PrinterProperty,
        EscPos,
        "PrintDensity"
    ),
    def!(
        "speed",
        Base,
        "Print speed",
        "Motor speed; lower speeds usually print darker.",
        Kind::Enum(SPEED_CHOICES),
        "0",
        PrinterProperty,
        EscPos,
        "PrintSpeed"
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
        "code_page",
        Base,
        "Code page",
        "Character table used for single-byte text.",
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
        "Multi-byte Chinese character mode.",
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
        "Standard line mode or page mode.",
        Kind::Enum(PRINT_MODE_CHOICES),
        "0",
        Hidden,
        Stored,
        ""
    ),
    // Paper -------------------------------------------------------------
    def!(
        "feed_lines",
        Paper,
        "Feed lines after print",
        "Paper feed before a cut.",
        Kind::Number {
            min: 0,
            max: 10,
            step: 1,
            unit: "lines"
        },
        "3",
        DocumentProperty,
        EscPos,
        "FeedLines",
        action
    ),
    def!(
        "paper_save",
        Paper,
        "Paper save",
        "Reduce blank space at the top and bottom of a page (0 = off).",
        Kind::Number {
            min: 0,
            max: 100,
            step: 5,
            unit: "%"
        },
        "0",
        PrinterProperty,
        Stored,
        "PaperSave"
    ),
    def!(
        "left_margin",
        Paper,
        "Left margin",
        "Left margin in dots.",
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
        "Beep after printing.",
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
    def!(
        "line_spacing",
        Print,
        "Line spacing",
        "Line spacing in dots.",
        Kind::Number {
            min: 0,
            max: 255,
            step: 1,
            unit: "dots"
        },
        "30",
        DocumentProperty,
        EscPos,
        "LineSpacing"
    ),
    // Heat --------------------------------------------------------------
    def!(
        "heat_time",
        Heat,
        "Heat time",
        "Thermal head heating time (model dependent).",
        Kind::Number {
            min: 0,
            max: 255,
            step: 1,
            unit: ""
        },
        "80",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "heat_interval",
        Heat,
        "Heat interval",
        "Cooling interval between heating pulses.",
        Kind::Number {
            min: 0,
            max: 255,
            step: 1,
            unit: ""
        },
        "20",
        Hidden,
        Stored,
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
        PrinterProperty,
        Stored,
        "BlackMark"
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
        Stored,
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
        Stored,
        ""
    ),
    def!(
        "black_mark_print_position",
        BlackMark,
        "Print start position",
        "Offset from the mark to the print position.",
        Kind::Number {
            min: 0,
            max: 100,
            step: 1,
            unit: "mm"
        },
        "10",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "black_mark_cut_position",
        BlackMark,
        "Cut position",
        "Offset from the mark to the cut position.",
        Kind::Number {
            min: 0,
            max: 100,
            step: 1,
            unit: "mm"
        },
        "10",
        Hidden,
        Stored,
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
        Stored,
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
        Stored,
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
        Stored,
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
        Stored,
        ""
    ),
    def!(
        "network_port",
        Communication,
        "TCP port",
        "Raw printing port (9100 by default).",
        Kind::Number {
            min: 1,
            max: 65535,
            step: 1,
            unit: ""
        },
        "9100",
        Hidden,
        Stored,
        ""
    ),
    def!(
        "wifi_mode",
        Communication,
        "Wi-Fi mode",
        "Station mode joins an access point.",
        Kind::Enum(WIFI_MODE_CHOICES),
        "0",
        Hidden,
        Stored,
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
        Stored,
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
        Stored,
        ""
    ),
    // Logo --------------------------------------------------------------
    def!(
        "logo_slot",
        Logo,
        "Logo slot",
        "NV logo slot used by the logo tools.",
        Kind::Number {
            min: 0,
            max: 7,
            step: 1,
            unit: ""
        },
        "0",
        Hidden,
        Stored,
        ""
    ),
];

/// Look up a setting definition by id.
pub fn def(id: &str) -> Option<&'static SettingDef> {
    SETTING_DEFS.iter().find(|d| d.id == id)
}

/// True when `id` names a secret setting. Secret values are excluded from
/// [`PrinterSettings::port_values`] and must never be persisted to the
/// registry or logged.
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterSettings {
    values: BTreeMap<&'static str, SettingValue>,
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

    pub fn get_bool(&self, id: &str) -> bool {
        self.get(id).map(SettingValue::as_bool).unwrap_or(false)
    }

    pub fn get_str(&self, id: &str) -> &str {
        self.get(id).and_then(SettingValue::as_str).unwrap_or("")
    }

    /// Set a value after checking it against the definition.
    ///
    /// The value is stored in the canonical type of the setting (toggles as
    /// [`SettingValue::Bool`], numbers and enums as [`SettingValue::Number`]).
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

    /// Pretty label for a value, using the choice table when there is one.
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
            Kind::Number { unit, .. } => {
                let n = value.as_u32().unwrap_or(0);
                if unit.is_empty() {
                    n.to_string()
                } else {
                    format!("{n} {unit}")
                }
            }
            Kind::Text { secret, .. } => {
                if secret {
                    "********".into()
                } else {
                    value.to_string()
                }
            }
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

    /// Per-port settings written to the port monitor's registry key.
    ///
    /// Secret settings (see [`is_secret`]) are excluded: neither the spooler
    /// nor the port monitor needs them, and the key is readable by users.
    pub fn port_values(&self) -> Vec<(&'static str, SettingValue)> {
        SETTING_DEFS
            .iter()
            .filter(|d| !d.is_secret())
            .filter_map(|d| self.get(d.id).map(|v| (d.id, v.clone())))
            .collect()
    }

    // -- ESC/POS --------------------------------------------------------

    /// Build the command stream that applies the printer *mode* settings.
    ///
    /// One-shot actions (feed, cut, buzzer, drawer kick) are never part of
    /// this stream, so applying settings does not move paper or open the
    /// drawer; use [`PrinterSettings::action_escpos`] for those.
    pub fn to_escpos(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // Start from a known state; the table order is intentional.
        out.extend_from_slice(&[rongta_escpos::ESC, b'@']);
        for def in SETTING_DEFS {
            if def.apply != Apply::EscPos || def.action {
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

    /// End-of-job action sequence for these settings: feed `feed_lines`,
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
        if self.get_u32("feed_lines") > 0 {
            push("feed_lines");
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

    /// Parse an INI file, skipping values that cannot be used; returns one
    /// message per skipped line (see [`ini::decode_lenient`]).
    pub fn from_ini_lenient(text: &str) -> (Self, Vec<String>) {
        ini::decode_lenient(text)
    }
}

/// Parse a user supplied value for a setting.
///
/// Enumerated settings accept either the numeric value or the option label
/// (case-insensitive); toggles accept on/off/true/false/yes/no/1/0. Numeric
/// input is trimmed; text is taken verbatim (leading and trailing spaces are
/// significant in SSIDs and keys).
pub fn parse_value(id: &str, text: &str) -> Result<SettingValue, String> {
    let def = def(id).ok_or_else(|| format!("unknown setting {id}"))?;
    let value = match def.kind {
        Kind::Text { .. } => SettingValue::Text(text.to_string()),
        Kind::Toggle => match text.trim().to_ascii_lowercase().as_str() {
            "on" | "true" | "yes" | "1" => SettingValue::Bool(true),
            "off" | "false" | "no" | "0" => SettingValue::Bool(false),
            _ => return Err(format!("{id} expects on/off")),
        },
        Kind::Number { .. } => SettingValue::Number(
            text.trim()
                .parse()
                .map_err(|_| format!("{id} expects a number"))?,
        ),
        Kind::Enum(choices) => {
            let text = text.trim();
            if let Ok(n) = text.parse::<u32>() {
                SettingValue::Number(n)
            } else if let Some(choice) = choices.iter().find(|c| c.label.eq_ignore_ascii_case(text))
            {
                SettingValue::Number(choice.value)
            } else {
                return Err(format!("{id}: unknown option {text}"));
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
                Err(format!("{} has no option {v}", def.id))
            }
        }
        Kind::Number { min, max, .. } => {
            let v = match value {
                SettingValue::Number(n) => n,
                _ => return Err(format!("{} expects a number", def.id)),
            };
            if (min..=max).contains(&v) {
                Ok(SettingValue::Number(v))
            } else {
                Err(format!("{} must be between {min} and {max}", def.id))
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
    }
}

/// Every selectable value of a setting.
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
        Kind::Text { .. } => Vec::new(),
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
        Kind::Number { unit, .. } => {
            if unit.is_empty() {
                value.to_string()
            } else {
                format!("{value} {unit}")
            }
        }
        Kind::Text { .. } => String::new(),
    }
}

// ---------------------------------------------------------------------------
// ESC/POS encoding
// ---------------------------------------------------------------------------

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
        "density" => out.extend_from_slice(&[0x1D, 0x28, 0x4B, 0x02, 0x00, 0x31, value as u8]),
        "speed" => out.extend_from_slice(&[0x1D, 0x28, 0x4B, 0x02, 0x00, 0x32, value as u8]),
        "paper_width" => {
            let dots: u16 = match value {
                58 => 384,
                76 => 512,
                _ => 576,
            };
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
        "feed_lines" => out.extend_from_slice(&[0x1B, 0x64, value as u8]),
        "left_margin" => {
            out.extend_from_slice(&[0x1D, 0x4C, (value & 0xFF) as u8, (value >> 8) as u8])
        }
        "cut_mode" => out.extend_from_slice(&[0x1D, 0x56, u8::from(value != 0)]),
        "buzzer" => {
            // 0 = off: no command at all rather than "beep 0 times".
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
        "line_spacing" => out.extend_from_slice(&[0x1B, 0x33, value as u8]),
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
        settings.set_bool("inverse", true).unwrap();
        let text = settings.to_ini();
        let back = PrinterSettings::from_ini(&text).unwrap();
        assert_eq!(settings, back);
    }

    #[test]
    fn rejects_out_of_range_values() {
        let mut settings = PrinterSettings::default();
        assert!(settings.set_u32("density", 99).is_err());
        assert!(settings.set_u32("paper_width", 81).is_err());
        assert!(settings.set_text("network_ip", "x".repeat(40)).is_err());
    }

    #[test]
    fn density_command_matches_gs_open_k() {
        let settings = PrinterSettings::default();
        let cmd = escpos_command("density", 8, &settings).unwrap();
        assert_eq!(cmd, vec![0x1D, 0x28, 0x4B, 0x02, 0x00, 0x31, 8]);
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
            w == [0x1B, 0x64] // ESC d (feed)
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
        settings.set_u32("feed_lines", 5).unwrap();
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
        for id in ["cut_mode", "feed_lines", "buzzer", "drawer_kick"] {
            assert!(is_action(id), "{id}");
        }
        assert!(!is_action("density"));
    }

    #[test]
    fn action_stream_follows_settings() {
        let mut settings = PrinterSettings::default();
        // defaults: feed 3, partial cut, auto cut on, no drawer, no buzzer
        assert_eq!(settings.action_escpos(), vec![0x1B, 0x64, 3, 0x1D, 0x56, 1]);
        settings.set_bool("auto_cut", false).unwrap();
        settings.set_u32("feed_lines", 0).unwrap();
        assert!(settings.action_escpos().is_empty());
        settings.set_bool("drawer_kick", true).unwrap();
        settings.set_u32("buzzer", 1).unwrap();
        assert_eq!(
            settings.action_escpos(),
            vec![0x1B, 0x70, 0x00, 0x19, 0xFF, 0x1B, 0x42, 1, 50]
        );
    }

    #[test]
    fn secrets_are_not_port_values() {
        let mut settings = PrinterSettings::default();
        settings.set_text("wifi_key", "hunter22").unwrap();
        assert!(is_secret("wifi_key"));
        assert!(!is_secret("wifi_ssid"));
        assert!(!is_secret("no_such_setting"));
        let values = settings.port_values();
        assert!(values.iter().all(|(id, _)| !is_secret(id)));
        assert!(values.iter().any(|(id, _)| *id == "wifi_ssid"));
        assert!(!settings.to_ini_without_secrets().contains("hunter22"));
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
        s.set("inverse", SettingValue::Number(1)).unwrap();
        assert_eq!(s.get("inverse"), Some(&SettingValue::Bool(true)));
        assert!(s.set("density", SettingValue::Bool(true)).is_err());
        assert_eq!(PrinterSettings::from_ini(&s.to_ini()).unwrap(), s);
    }

    #[test]
    fn escpos_command_rejects_out_of_range_values() {
        let s = PrinterSettings::default();
        assert!(escpos_command("feed_lines", 300, &s).is_none());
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
    fn apply_stream_contains_paper_width_and_density() {
        let mut settings = PrinterSettings::default();
        settings.set_u32("paper_width", 58).unwrap();
        settings.set_u32("density", 4).unwrap();
        let bytes = settings.to_escpos();
        assert_eq!(&bytes[..2], &[rongta_escpos::ESC, b'@']);
        assert!(bytes.windows(4).any(|w| w == [0x1D, 0x57, 0x80, 0x01]));
        assert!(bytes
            .windows(7)
            .any(|w| w == [0x1D, 0x28, 0x4B, 0x02, 0x00, 0x31, 4]));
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
