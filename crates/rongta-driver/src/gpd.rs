//! GPD generation for the Rongta UniDrv minidriver.
//!
//! The generated file is self-contained: it uses `*Name` for every feature and
//! option, so no Rongta resource DLL is needed, and it sends plain ESC/POS
//! commands instead of calling into an OEM render DLL. Windows therefore shows
//! the settings in the normal printer property sheets and prints through the
//! inbox UniDrv raster path.

use rongta_settings::{feed_command, feed_mm_to_dots, GpdFeature, PrinterSettings};

use crate::models::{dots_for, DriverVariant};

/// Inputs for one GPD file (one installed driver variant).
#[derive(Debug, Clone)]
pub struct GpdConfig {
    pub variant: DriverVariant,
    pub model_name: String,
    pub settings: PrinterSettings,
}

impl GpdConfig {
    pub fn for_variant(variant: &DriverVariant) -> Self {
        let mut settings = PrinterSettings::default();
        settings
            .set_u32("paper_width", variant.paper_width_mm)
            .expect("paper width is a valid option");
        GpdConfig {
            variant: *variant,
            model_name: format!("Rongta Receipt Printer ({})", variant.name),
            settings,
        }
    }

    /// A name only this project uses (`WRONGTA_` prefix), so it never meets
    /// another vendor's file in the spooler's shared driver directory.
    pub fn file_name(&self) -> String {
        format!(
            "WRONGTA_{}_{}.GPD",
            self.variant.paper_width_mm, self.variant.dpi
        )
    }

    /// Unidrv reads the OEM configuration from an INI next to the GPD with
    /// the same base name.
    pub fn ini_file_name(&self) -> String {
        self.file_name().replace(".GPD", ".INI")
    }
}

/// Name of the OEM UI plug-in DLL.
pub const OEM_UI_DLL: &str = "wrongta_ui.dll";

/// Unidrv OEM configuration file. It lists our UI plug-in.
pub fn generate_ini() -> String {
    format!("[OEMFiles]\nOEMConfigFile1={OEM_UI_DLL}\n")
}

/// Escape a GPD string literal (feature and option names).
///
/// Characters with a meaning inside GPD strings (`"`, `<`, `>`, `%`) and
/// control characters are dropped, so a label can never turn into hex data
/// or a parameter reference.
fn quote(text: &str) -> String {
    let clean: String = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>' | '%'))
        .collect();
    format!("\"{clean}\"")
}

/// Render bytes as GPD hex data: every byte becomes `<XX>`, e.g. ESC @ is
/// `<1B><40>`.
///
/// In a GPD command string only text inside `<...>` is hex; any character
/// outside the brackets is sent literally. Every command byte this
/// generator emits therefore goes through this function, so no byte can be
/// sent as its ASCII digits by mistake.
pub fn gpd_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("<{byte:02X}>")).collect()
}

/// One piece of a GPD `*Cmd` value.
#[derive(Debug, Clone, Copy)]
enum Part<'a> {
    /// Literal command bytes, written with [`gpd_hex`].
    Bytes(&'a [u8]),
    /// A parameter reference such as `%l{NumOfDataBytes / 24}`.
    Param(&'a str),
}

/// Build a `*Cmd` value from bytes and parameter references. An empty
/// command is written as `"<>"`, as in the vendor GPD.
fn cmd_value(parts: &[Part<'_>]) -> String {
    let mut out = Vec::new();
    for part in parts {
        match part {
            Part::Bytes([]) => {}
            Part::Bytes(bytes) => out.push(format!("\"{}\"", gpd_hex(bytes))),
            Part::Param(param) => out.push((*param).to_string()),
        }
    }
    if out.is_empty() {
        "\"<>\"".to_string()
    } else {
        out.join(" ")
    }
}

fn paper_option_name(width_mm: u32) -> String {
    format!("P{width_mm}")
}

fn resolution_option_name(dpi: u32) -> String {
    format!("R{dpi}")
}

/// Rows per raster band. Unidrv hands the minidriver bands of this many
/// rows, and the `GS v 0` header announces the same height.
pub const BAND_ROWS: u8 = 24;

/// ESC @: initialize the printer.
const CMD_INIT: [u8; 2] = [0x1B, 0x40];
/// GS v 0, mode 0 (normal density): raster bit image. The data that follows
/// the header is row-major, most significant bit = leftmost dot, which is
/// Unidrv's `H_BYTE` output format.
const CMD_RASTER: [u8; 4] = [0x1D, 0x76, 0x30, 0x00];
/// ESC J n: feed n motion units (Unidrv's relative Y move).
const CMD_FEED_UNITS: [u8; 2] = [0x1B, 0x4A];
/// GS V m: cut (m = 0 full, 1 partial).
const CMD_CUT_FULL: [u8; 3] = [0x1D, 0x56, 0x00];
const CMD_CUT_PARTIAL: [u8; 3] = [0x1D, 0x56, 0x01];

/// GS W nL nH: printable area width in dots.
fn cmd_print_width(dots: u32) -> [u8; 4] {
    let dots = u16::try_from(dots).unwrap_or(u16::MAX).to_le_bytes();
    [0x1D, 0x57, dots[0], dots[1]]
}

/// GPD feature names of the settings that are handled by dedicated
/// features of this generator rather than generically.
const SETTING_FEATURE_CUT: &str = "CutMode";
const SETTING_FEATURE_FEED: &str = "FeedAfterPrint";
const SETTING_FEATURE_PAPER_WIDTH: &str = "PaperWidth";

/// Small line writer for the GPD text.
struct Writer {
    out: String,
}

impl Writer {
    fn line(&mut self, indent: usize, text: &str) {
        for _ in 0..indent {
            self.out.push_str("    ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// `*Command: name { [*Order: order] *Cmd: value }`.
    fn command(&mut self, indent: usize, name: &str, order: Option<&str>, value: &str) {
        self.line(indent, &format!("*Command: {name}"));
        self.line(indent, "{");
        if let Some(order) = order {
            self.line(indent + 1, &format!("*Order: {order}"));
        }
        self.line(indent + 1, &format!("*Cmd: {value}"));
        self.line(indent, "}");
    }

    /// A `CmdSelect` for an option; nothing at all when `bytes` is empty
    /// (an option without a command sends nothing).
    fn select(&mut self, indent: usize, order: &str, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.command(
                indent,
                "CmdSelect",
                Some(order),
                &cmd_value(&[Part::Bytes(bytes)]),
            );
        }
    }
}

/// Paper cut options of the `PaperCut` feature: (option, label, order, command).
fn cut_options() -> [(&'static str, &'static str, &'static str, &'static [u8]); 4] {
    [
        (
            "PartialAfterPage",
            "Partial cut after each page",
            "PAGE_FINISH.5",
            &CMD_CUT_PARTIAL,
        ),
        (
            "FullAfterPage",
            "Full cut after each page",
            "PAGE_FINISH.5",
            &CMD_CUT_FULL,
        ),
        (
            "AfterDocument",
            "Partial cut at end of document",
            "DOC_FINISH.5",
            &CMD_CUT_PARTIAL,
        ),
        ("NoCut", "Do not cut", "PAGE_FINISH.5", &[]),
    ]
}

/// Default `PaperCut` option for the given settings (`auto_cut`, `cut_mode`).
fn default_cut_option(settings: &PrinterSettings) -> &'static str {
    if !settings.get_bool("auto_cut") {
        "NoCut"
    } else if settings.get_u32("cut_mode") == 0 {
        "FullAfterPage"
    } else {
        "PartialAfterPage"
    }
}

/// Order of an action feature (one that moves paper or triggers hardware).
/// Actions are never sent at `DOC_SETUP`: feeding belongs before the cut at
/// the end of each page, everything else after the end of the document.
fn action_order(feature: &str, index: usize) -> String {
    if feature == SETTING_FEATURE_FEED {
        "PAGE_FINISH.4".to_string()
    } else {
        format!("DOC_FINISH.{}", 10 + index)
    }
}

/// Write one feature generated from `rongta-settings`.
fn write_setting_feature(w: &mut Writer, feature: &GpdFeature, order: &str) {
    w.line(0, &format!("*Feature: {}", feature.name));
    w.line(0, "{");
    w.line(1, &format!("*Name: {}", quote(&feature.label)));
    w.line(
        1,
        &format!(
            "*FeatureType: {}",
            if feature.printer_property {
                "PRINTER_PROPERTY"
            } else {
                "DOC_PROPERTY"
            }
        ),
    );
    w.line(1, &format!("*DefaultOption: V{}", feature.default));
    for option in &feature.options {
        w.line(1, &format!("*Option: V{}", option.value));
        w.line(1, "{");
        w.line(2, &format!("*Name: {}", quote(&option.label)));
        w.select(2, order, &option.command);
        w.line(1, "}");
    }
    w.line(0, "}");
    w.line(0, "");
}

/// Generate the complete GPD text.
pub fn generate_gpd(config: &GpdConfig) -> String {
    let variant = config.variant;
    let dpi = variant.dpi;
    let mut w = Writer { out: String::new() };

    w.line(0, "*GPDSpecVersion: \"1.0\"");
    // Without this include, PTGetPrintCapabilities fails with 0x80004005
    // on the queue. The installer registers Microsoft's STDNAMES.GPD as
    // a dependent file.
    w.line(0, "*Include: \"StdNames.gpd\"");
    w.line(0, "*GPDFileVersion: \"1.0\"");
    w.line(0, &format!("*GPDFileName: {}", quote(&config.file_name())));
    w.line(0, &format!("*ModelName: {}", quote(&config.model_name)));
    w.line(0, &format!("*MasterUnits: PAIR({dpi}, {dpi})"));
    w.line(0, "*PrinterType: SERIAL");
    w.line(0, "*UseSpaceForXMove?: FALSE");
    w.line(0, "*RotateCoordinate?: FALSE");
    w.line(0, "*RotateRaster?: FALSE");
    w.line(0, "");

    // -- Raster data path ------------------------------------------------
    // Same layout as the vendor GPD, which drives these printers through
    // the same GS v 0 command: Unidrv sends 24-row bands as horizontal
    // bytes (row-major, MSB = leftmost dot, 1 = black), which is exactly
    // the GS v 0 data layout; vertical gaps are skipped with ESC J.
    w.line(0, "*OutputDataFormat: H_BYTE");
    w.line(0, "*OptimizeLeftBound?: FALSE");
    w.line(0, "*CursorXAfterSendBlockData: AT_GRXDATA_END");
    w.line(0, "*CursorYAfterSendBlockData: NO_MOVE");
    w.line(0, "*CursorXAfterCR: AT_CURSOR_X_ORIGIN");
    w.line(0, "*YMoveThreshold: *");
    w.line(0, &format!("*YMoveUnit: {dpi}"));
    w.line(0, "*EjectPageWithFF?: TRUE");
    w.command(
        0,
        "CmdYMoveRelDown",
        None,
        &cmd_value(&[
            Part::Bytes(&CMD_FEED_UNITS),
            Part::Param("%c[0,255]{max_repeat(DestYRel)}"),
        ]),
    );
    for name in ["CmdCR", "CmdLF", "CmdFF"] {
        // Line and form feeds would add blank paper: vertical movement is
        // done with CmdYMoveRelDown only.
        w.command(0, name, None, &cmd_value(&[]));
    }
    w.line(0, "");

    // -- Resolution and raster command -----------------------------------
    w.line(0, "*Feature: Resolution");
    w.line(0, "{");
    w.line(1, "*Name: \"Resolution\"");
    w.line(
        1,
        &format!("*DefaultOption: {}", resolution_option_name(dpi)),
    );
    w.line(1, &format!("*Option: {}", resolution_option_name(dpi)));
    w.line(1, "{");
    w.line(2, &format!("*Name: \"{dpi} x {dpi} dpi\""));
    w.line(2, &format!("*DPI: PAIR({dpi}, {dpi})"));
    w.line(2, &format!("*TextDPI: PAIR({dpi}, {dpi})"));
    w.line(2, &format!("*PinsPerLogPass: {BAND_ROWS}"));
    w.line(2, &format!("*PinsPerPhysPass: {BAND_ROWS}"));
    w.line(2, "*SpotDiameter: 100");
    // GS v 0 0 xL xH yL yH: width in bytes (the band's data size divided
    // by its row count), height = BAND_ROWS rows.
    w.command(
        2,
        "CmdSendBlockData",
        None,
        &cmd_value(&[
            Part::Bytes(&CMD_RASTER),
            Part::Param(&format!("%l{{NumOfDataBytes / {BAND_ROWS}}}")),
            Part::Bytes(&u16::from(BAND_ROWS).to_le_bytes()),
        ]),
    );
    w.line(1, "}");
    w.line(0, "}");
    w.line(0, "");

    // -- Paper size --------------------------------------------------------
    w.line(0, "*Feature: PaperSize");
    w.line(0, "{");
    w.line(1, "*Name: \"Paper Size\"");
    w.line(
        1,
        &format!(
            "*DefaultOption: {}",
            paper_option_name(variant.paper_width_mm)
        ),
    );
    for width in [58u32, 76, 80] {
        let dots = dots_for(width, dpi);
        w.line(1, &format!("*Option: {}", paper_option_name(width)));
        w.line(1, "{");
        w.line(2, &format!("*Name: \"{width} mm receipt\""));
        w.line(2, &format!("*PageDimensions: PAIR({dots}, 26182)"));
        w.line(2, &format!("*PrintableArea: PAIR({dots}, 26182)"));
        w.line(2, "*PrintableOrigin: PAIR(0, 0)");
        w.select(2, "DOC_SETUP.10", &cmd_print_width(dots));
        w.line(1, "}");
    }
    w.line(0, "}");
    w.line(0, "");

    // -- Orientation -------------------------------------------------------
    w.line(0, "*Feature: Orientation");
    w.line(0, "{");
    w.line(1, "*Name: \"Orientation\"");
    w.line(1, "*DefaultOption: PORTRAIT");
    w.line(1, "*Option: PORTRAIT");
    w.line(1, "{");
    w.line(2, "*Name: \"Portrait\"");
    w.line(1, "}");
    w.line(1, "*Option: LANDSCAPE_CC90");
    w.line(1, "{");
    w.line(2, "*Name: \"Landscape\"");
    w.line(1, "}");
    w.line(0, "}");
    w.line(0, "");

    // -- Input bin ---------------------------------------------------------
    // Microsoft marks InputBin as required in every GPD ("Standard
    // Features", learn.microsoft.com/windows-hardware/drivers/print/
    // standard-features), next to PaperSize and Resolution. Without it the
    // driver registers and the GPD compiles, but AddPrinter fails with
    // error 1003 when UniDrv initializes the new queue. One standard
    // option, as in the vendor's working GPD.
    w.line(0, "*Feature: InputBin");
    w.line(0, "{");
    w.line(1, "*Name: \"Paper Source\"");
    w.line(1, "*DefaultOption: AUTO");
    w.line(1, "*Option: AUTO");
    w.line(1, "{");
    w.line(2, "*Name: \"Automatic\"");
    w.line(1, "}");
    w.line(0, "}");
    w.line(0, "");

    // -- Cut ---------------------------------------------------------------
    // Replaces the `cut_mode` / `auto_cut` settings: one feature decides
    // whether and when to cut, so the paper is never cut twice.
    w.line(0, "*Feature: PaperCut");
    w.line(0, "{");
    w.line(1, "*Name: \"Paper Cut\"");
    w.line(1, "*FeatureType: DOC_PROPERTY");
    w.line(
        1,
        &format!("*DefaultOption: {}", default_cut_option(&config.settings)),
    );
    for (option, label, order, bytes) in cut_options() {
        w.line(1, &format!("*Option: {option}"));
        w.line(1, "{");
        w.line(2, &format!("*Name: {}", quote(label)));
        w.select(2, order, bytes);
        w.line(1, "}");
    }
    w.line(0, "}");
    w.line(0, "");

    // -- Action settings (feed, buzzer, cash drawer) -----------------------
    // Never at DOC_SETUP: they move paper or trigger hardware.
    let actions = config.settings.action_gpd_features();
    for (index, feature) in actions
        .iter()
        .filter(|f| f.name != SETTING_FEATURE_CUT)
        .enumerate()
    {
        if feature.name == SETTING_FEATURE_FEED {
            // The exact feed in this variant's own dots (ESC J n, split
            // above 255 dots): the settings crate assumes 203 dpi.
            let mut feed = feature.clone();
            for option in &mut feed.options {
                option.command = feed_command(feed_mm_to_dots(option.value, dpi));
            }
            write_setting_feature(&mut w, &feed, &action_order(&feed.name, index));
        } else {
            write_setting_feature(&mut w, feature, &action_order(&feature.name, index));
        }
    }

    // -- Mode settings exposed by rongta-settings --------------------------
    // The paper width is already set by the PaperSize feature, which also
    // decides the raster width; a second, independent width feature could
    // only contradict it.
    let modes = config.settings.gpd_features();
    for (order, feature) in (30u16..).zip(
        modes
            .iter()
            .filter(|f| f.name != SETTING_FEATURE_PAPER_WIDTH),
    ) {
        write_setting_feature(&mut w, feature, &format!("DOC_SETUP.{order}"));
    }

    // -- Document commands ---------------------------------------------------
    w.command(
        0,
        "CmdStartDoc",
        Some("DOC_SETUP.1"),
        &cmd_value(&[Part::Bytes(&CMD_INIT)]),
    );
    // Device-font emphasis. ESC/POS has no italic, so no italic commands.
    let simple: [(&str, &[u8]); 4] = [
        ("CmdBoldOn", &[0x1B, 0x45, 0x01]),
        ("CmdBoldOff", &[0x1B, 0x45, 0x00]),
        ("CmdUnderlineOn", &[0x1B, 0x2D, 0x01]),
        ("CmdUnderlineOff", &[0x1B, 0x2D, 0x00]),
    ];
    for (name, bytes) in simple {
        w.command(0, name, None, &cmd_value(&[Part::Bytes(bytes)]));
    }

    w.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DRIVER_VARIANTS;

    /// A decoded `*Cmd` value: literal bytes and parameter references.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Piece {
        Bytes(Vec<u8>),
        Param(String),
    }

    /// One `*Cmd` of the GPD with its enclosing constructs, e.g.
    /// `["Feature: PaperCut", "Option: NoCut", "Command: CmdSelect"]`.
    #[derive(Debug, Clone)]
    struct Cmd {
        path: Vec<String>,
        order: Option<String>,
        pieces: Vec<Piece>,
    }

    impl Cmd {
        fn bytes(&self) -> Vec<u8> {
            self.pieces
                .iter()
                .map(|p| match p {
                    Piece::Bytes(b) => b.clone(),
                    Piece::Param(p) => panic!("unexpected parameter {p} in {:?}", self.path),
                })
                .collect::<Vec<_>>()
                .concat()
        }
    }

    /// Decode a GPD quoted string. Only `<hex>` groups are allowed: a
    /// literal character outside the brackets is reported as an error,
    /// because Unidrv would send it as ASCII.
    fn decode_quoted(text: &str) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let mut rest = text;
        while !rest.is_empty() {
            let Some(after) = rest.strip_prefix('<') else {
                return Err(format!("literal text outside <>: {rest:?}"));
            };
            let end = after.find('>').ok_or("unterminated <")?;
            let hex: String = after[..end]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            if !hex.len().is_multiple_of(2) {
                return Err(format!("odd number of hex digits in <{hex}>"));
            }
            for i in (0..hex.len()).step_by(2) {
                out.push(u8::from_str_radix(&hex[i..i + 2], 16).map_err(|e| e.to_string())?);
            }
            rest = &after[end + 1..];
        }
        Ok(out)
    }

    /// Split a `*Cmd` value into quoted strings and parameter references.
    fn decode_value(value: &str) -> Result<Vec<Piece>, String> {
        let mut pieces = Vec::new();
        let mut rest = value.trim();
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix('"') {
                let end = after.find('"').ok_or("unterminated string")?;
                pieces.push(Piece::Bytes(decode_quoted(&after[..end])?));
                rest = after[end + 1..].trim_start();
            } else if rest.starts_with('%') {
                let end = rest.find('}').ok_or("unterminated parameter")?;
                pieces.push(Piece::Param(rest[..=end].to_string()));
                rest = rest[end + 1..].trim_start();
            } else {
                return Err(format!("unexpected text {rest:?}"));
            }
        }
        Ok(pieces)
    }

    /// Every `*Cmd` of a generated GPD.
    fn commands(gpd: &str) -> Vec<Cmd> {
        let mut stack: Vec<String> = Vec::new();
        let mut pending: Option<String> = None;
        let mut orders: Vec<Option<String>> = Vec::new();
        let mut out = Vec::new();
        for line in gpd.lines().map(str::trim) {
            if line == "{" {
                stack.push(pending.take().unwrap_or_default());
                orders.push(None);
            } else if line == "}" {
                stack.pop().expect("unbalanced braces");
                orders.pop();
            } else if let Some(rest) = line.strip_prefix('*') {
                let (key, value) = rest.split_once(':').expect("entry without colon");
                let value = value.trim();
                match key.trim() {
                    "Feature" | "Option" | "Command" => {
                        pending = Some(format!("{}: {value}", key.trim()))
                    }
                    "Order" => *orders.last_mut().unwrap() = Some(value.to_string()),
                    "Cmd" => {
                        let pieces = decode_value(value)
                            .unwrap_or_else(|e| panic!("{stack:?}: {e} in {value}"));
                        out.push(Cmd {
                            path: stack.clone(),
                            order: None,
                            pieces,
                        });
                    }
                    _ => {}
                }
            }
            // Attach the order (it may come before or after *Cmd).
            if let (Some(cmd), Some(Some(order))) = (out.last_mut(), orders.last()) {
                if cmd.path == stack && cmd.order.is_none() {
                    cmd.order = Some(order.clone());
                }
            }
        }
        assert!(stack.is_empty(), "unbalanced braces");
        out
    }

    fn find<'a>(cmds: &'a [Cmd], path: &[&str]) -> &'a Cmd {
        cmds.iter()
            .find(|c| c.path == path)
            .unwrap_or_else(|| panic!("no command at {path:?}"))
    }

    fn all_gpds() -> Vec<(DriverVariant, String)> {
        DRIVER_VARIANTS
            .iter()
            .map(|v| (*v, generate_gpd(&GpdConfig::for_variant(v))))
            .collect()
    }

    #[test]
    fn every_command_byte_is_hex_inside_brackets() {
        for (variant, gpd) in all_gpds() {
            // `commands` panics on any literal text outside <>.
            let cmds = commands(&gpd);
            assert!(cmds.len() > 20, "too few commands in {}", variant.name);
            for line in gpd.lines().filter(|l| l.contains("*Cmd")) {
                assert!(line.trim_start().starts_with("*Cmd: "), "{line}");
            }
        }
        assert!(decode_quoted("<1B>40").is_err());
        assert!(decode_quoted("<1D>v0<00>").is_err());
        assert_eq!(
            decode_quoted("<1B40><0A 0D>").unwrap(),
            vec![0x1B, 0x40, 0x0A, 0x0D]
        );
    }

    #[test]
    fn document_commands_send_the_right_bytes() {
        for (_, gpd) in all_gpds() {
            let cmds = commands(&gpd);
            let start = find(&cmds, &["Command: CmdStartDoc"]);
            assert_eq!(start.bytes(), vec![0x1B, 0x40]);
            assert_eq!(start.order.as_deref(), Some("DOC_SETUP.1"));
            assert_eq!(
                find(&cmds, &["Command: CmdBoldOn"]).bytes(),
                [0x1B, 0x45, 1]
            );
            assert_eq!(
                find(&cmds, &["Command: CmdBoldOff"]).bytes(),
                [0x1B, 0x45, 0]
            );
            assert_eq!(
                find(&cmds, &["Command: CmdUnderlineOn"]).bytes(),
                [0x1B, 0x2D, 1]
            );
            assert_eq!(
                find(&cmds, &["Command: CmdUnderlineOff"]).bytes(),
                [0x1B, 0x2D, 0]
            );
            assert!(!gpd.contains("Italic"), "ESC/POS has no italic");
            for name in ["CmdCR", "CmdLF", "CmdFF"] {
                assert!(find(&cmds, &[&format!("Command: {name}")])
                    .bytes()
                    .is_empty());
            }
        }
    }

    #[test]
    fn raster_commands_match_gs_v_0() {
        for (variant, gpd) in all_gpds() {
            let cmds = commands(&gpd);
            let block = find(
                &cmds,
                &[
                    "Feature: Resolution",
                    &format!("Option: R{}", variant.dpi),
                    "Command: CmdSendBlockData",
                ],
            );
            assert_eq!(
                block.pieces,
                vec![
                    Piece::Bytes(vec![0x1D, 0x76, 0x30, 0x00]),
                    Piece::Param("%l{NumOfDataBytes / 24}".into()),
                    Piece::Bytes(vec![BAND_ROWS, 0x00]),
                ]
            );
            // GS v 0 takes row-major data, MSB = leftmost dot, for exactly
            // the number of rows Unidrv puts in a band.
            assert!(gpd.contains("*OutputDataFormat: H_BYTE"));
            assert!(gpd.contains(&format!("*PinsPerLogPass: {BAND_ROWS}")));
            let ymove = find(&cmds, &["Command: CmdYMoveRelDown"]);
            assert_eq!(
                ymove.pieces,
                vec![
                    Piece::Bytes(vec![0x1B, 0x4A]),
                    Piece::Param("%c[0,255]{max_repeat(DestYRel)}".into()),
                ]
            );
            assert!(gpd.contains(&format!("*YMoveUnit: {}", variant.dpi)));
        }
    }

    #[test]
    fn paper_size_sets_print_width_with_gs_w() {
        for (variant, gpd) in all_gpds() {
            let cmds = commands(&gpd);
            for width in [58u32, 76, 80] {
                let dots = dots_for(width, variant.dpi);
                let cmd = find(
                    &cmds,
                    &[
                        "Feature: PaperSize",
                        &format!("Option: P{width}"),
                        "Command: CmdSelect",
                    ],
                );
                assert_eq!(
                    cmd.bytes(),
                    vec![0x1D, 0x57, (dots & 0xFF) as u8, (dots >> 8) as u8]
                );
                assert_eq!(cmd.order.as_deref(), Some("DOC_SETUP.10"));
            }
            assert!(gpd.contains(&format!("*DefaultOption: P{}", variant.paper_width_mm)));
            assert!(
                !gpd.contains("*Feature: PaperWidth"),
                "duplicate width feature"
            );
        }
    }

    #[test]
    fn cut_and_feed_send_gs_v_and_esc_d() {
        let gpd = generate_gpd(&GpdConfig::for_variant(&DRIVER_VARIANTS[2]));
        let cmds = commands(&gpd);
        let cut = |option: &str| {
            cmds.iter()
                .find(|c| {
                    c.path
                        == [
                            "Feature: PaperCut",
                            &format!("Option: {option}"),
                            "Command: CmdSelect",
                        ]
                })
                .cloned()
        };
        let partial = cut("PartialAfterPage").unwrap();
        assert_eq!(partial.bytes(), [0x1D, 0x56, 0x01]);
        assert_eq!(partial.order.as_deref(), Some("PAGE_FINISH.5"));
        let full = cut("FullAfterPage").unwrap();
        assert_eq!(full.bytes(), [0x1D, 0x56, 0x00]);
        let doc = cut("AfterDocument").unwrap();
        assert_eq!(doc.bytes(), [0x1D, 0x56, 0x01]);
        assert_eq!(doc.order.as_deref(), Some("DOC_FINISH.5"));
        assert!(cut("NoCut").is_none(), "no cut must send nothing");
        // Defaults: auto_cut on, partial cut.
        assert!(gpd.contains("*DefaultOption: PartialAfterPage"));
        // The cut_mode setting is covered by PaperCut, not a second feature.
        assert!(!gpd.contains("*Feature: CutMode"));

        // Feed after print: none, then 1 to 30 mm as exact ESC J feeds at
        // PAGE_FINISH, before the cut. No ESC d, no ESC 3, no LineSpacing.
        assert!(!cmds.iter().any(|c| c.path
            == ["Feature: FeedAfterPrint", "Option: V0", "Command: CmdSelect"]));
        for mm in 1u32..=30 {
            let feed = find(
                &cmds,
                &[
                    "Feature: FeedAfterPrint",
                    &format!("Option: V{mm}"),
                    "Command: CmdSelect",
                ],
            );
            let dots = (f64::from(mm) * 203.0 / 25.4).round() as u8;
            assert_eq!(feed.bytes(), [0x1B, 0x4A, dots], "{mm} mm");
            assert_eq!(feed.order.as_deref(), Some("PAGE_FINISH.4"));
        }
        assert!(gpd.contains("*Feature: FeedAfterPrint\n{\n    *Name: \"Feed after print\"\n    *FeatureType: DOC_PROPERTY\n    *DefaultOption: V11\n"));
        assert!(gpd.contains("    *Option: V0\n    {\n        *Name: \"None\"\n    }\n"));
        assert!(!gpd.contains("*Feature: FeedLines") && !gpd.contains("*Feature: LineSpacing"));
        assert!(!gpd.contains("<1B><64>") && !gpd.contains("<1B><33>"));
    }

    #[test]
    fn feed_uses_each_variants_dpi() {
        for (variant, gpd) in all_gpds() {
            let cmds = commands(&gpd);
            for mm in 1u32..=30 {
                let feed = find(
                    &cmds,
                    &[
                        "Feature: FeedAfterPrint",
                        &format!("Option: V{mm}"),
                        "Command: CmdSelect",
                    ],
                );
                let dots = (f64::from(mm) * f64::from(variant.dpi) / 25.4).round() as u32;
                let mut want = Vec::new();
                let mut left = dots;
                while left > 0 {
                    let n = left.min(255);
                    want.extend_from_slice(&[0x1B, 0x4A, n as u8]);
                    left -= n;
                }
                assert_eq!(feed.bytes(), want, "{} {mm} mm", variant.name);
            }
        }
    }

    /// With too many GPD options, AddPrinter fails for Unidrv with
    /// error 1003. On Windows 11 26H2, queue creation failed with 355 options
    /// (255 for LineSpacing) and succeeded with 261 or fewer. Microsoft
    /// documents no limit, so keep the count well below 261.
    #[test]
    fn option_counts_stay_well_under_the_measured_limit() {
        for (variant, gpd) in all_gpds() {
            let mut total = 0;
            for block in gpd.split("\n*Feature: ").skip(1) {
                let body = block.split("\n}\n").next().unwrap_or_default();
                let options = body.lines().filter(|l| l.starts_with("    *Option: ")).count();
                assert!(options <= 64, "{} has a feature with {options} options", variant.name);
                total += options;
            }
            assert!(total <= 200, "{} has {total} options in all", variant.name);
        }
    }

    #[test]
    fn cut_default_follows_the_settings() {
        let mut config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        config.settings.set_bool("auto_cut", false).unwrap();
        assert!(generate_gpd(&config).contains("*DefaultOption: NoCut"));
        config.settings.set_bool("auto_cut", true).unwrap();
        config.settings.set_u32("cut_mode", 0).unwrap();
        assert!(generate_gpd(&config).contains("*DefaultOption: FullAfterPage"));
    }

    #[test]
    fn actions_are_never_sent_at_setup() {
        for (_, gpd) in all_gpds() {
            let cmds = commands(&gpd);
            for cmd in &cmds {
                let order = cmd.order.as_deref().unwrap_or("");
                let feature = cmd.path.first().map(String::as_str).unwrap_or("");
                if matches!(
                    feature,
                    "Feature: PaperCut"
                        | "Feature: FeedAfterPrint"
                        | "Feature: Buzzer"
                        | "Feature: CashDrawer"
                ) {
                    assert!(
                        order.starts_with("PAGE_FINISH") || order.starts_with("DOC_FINISH"),
                        "{:?} at {order}",
                        cmd.path
                    );
                }
                if order.ends_with("_SETUP") || order.contains("_SETUP.") {
                    let bytes: Vec<u8> = cmd
                        .pieces
                        .iter()
                        .filter_map(|p| match p {
                            Piece::Bytes(b) => Some(b.clone()),
                            Piece::Param(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .concat();
                    for action in [[0x1D, 0x56], [0x1B, 0x64], [0x1B, 0x4A], [0x1B, 0x42], [0x1B, 0x70]] {
                        assert!(
                            !bytes.windows(2).any(|w| w == action),
                            "{:?} sends an action at {order}",
                            cmd.path
                        );
                    }
                }
            }
            let drawer = find(
                &cmds,
                &["Feature: CashDrawer", "Option: V1", "Command: CmdSelect"],
            );
            assert_eq!(drawer.bytes(), [0x1B, 0x70, 0x00, 0x19, 0xFF]);
            assert!(drawer.order.as_deref().unwrap().starts_with("DOC_FINISH."));
            // "Off" options send nothing at all.
            assert!(!cmds
                .iter()
                .any(|c| c.path == ["Feature: CashDrawer", "Option: V0", "Command: CmdSelect"]));
            assert!(!cmds
                .iter()
                .any(|c| c.path == ["Feature: Buzzer", "Option: V0", "Command: CmdSelect"]));
        }
    }

    #[test]
    fn settings_appear_as_windows_features() {
        let gpd = generate_gpd(&GpdConfig::for_variant(&DRIVER_VARIANTS[2]));
        for feature in ["CodePage", "Font", "PaperCut", "CashDrawer", "PanelButtons"] {
            assert!(
                gpd.contains(&format!("*Feature: {feature}")),
                "missing {feature}"
            );
        }
        // Density and speed are not supported on the RP332: Rongta never
        // sends GS ( K, so the GPD has neither feature nor command.
        for feature in ["PrintDensity", "PrintSpeed"] {
            assert!(!gpd.contains(&format!("*Feature: {feature}")), "{feature}");
        }
        assert!(!gpd.contains("<1D><28><4B>"));
        let cmds = commands(&gpd);
        // 16 -> code page command ESC t 10
        let cp = find(
            &cmds,
            &["Feature: CodePage", "Option: V16", "Command: CmdSelect"],
        );
        assert_eq!(cp.bytes(), [0x1B, 0x74, 0x10]);
        assert!(cp.order.as_deref().unwrap().starts_with("DOC_SETUP."));
    }

    /// Each variant's private features must match the queue settings in
    /// rongta-settings by name and feature type. The app uses each name
    /// to find the setting in the print ticket or printer properties.
    #[test]
    fn private_features_are_exactly_the_queue_settings() {
        const STANDARD: [&str; 4] = ["Resolution", "PaperSize", "Orientation", "InputBin"];
        let mut want: Vec<(String, &str)> = rongta_settings::queue_defs()
            .map(|d| {
                let kind = match d.queue_store() {
                    Some(rongta_settings::QueueStore::PrintTicket) => "DOC_PROPERTY",
                    Some(rongta_settings::QueueStore::PrinterProperty) => "PRINTER_PROPERTY",
                    None => unreachable!("queue_defs yields queue settings only"),
                };
                (d.queue_feature().unwrap().to_string(), kind)
            })
            .collect();
        want.sort();
        assert_eq!(want.len(), 11);
        for variant in DRIVER_VARIANTS {
            let gpd = generate_gpd(&GpdConfig::for_variant(variant));
            let mut got: Vec<(String, &str)> = Vec::new();
            for block in gpd.split("\n*Feature: ").skip(1) {
                let name = block.lines().next().unwrap().trim().to_string();
                if STANDARD.contains(&name.as_str()) {
                    continue;
                }
                let kind = if block.contains("*FeatureType: PRINTER_PROPERTY") {
                    "PRINTER_PROPERTY"
                } else if block.contains("*FeatureType: DOC_PROPERTY") {
                    "DOC_PROPERTY"
                } else {
                    "none"
                };
                got.push((name, kind));
            }
            got.sort();
            assert_eq!(got, want, "{}", variant.name);
        }
    }

    #[test]
    fn every_variant_includes_stdnames_second() {
        for (variant, gpd) in all_gpds() {
            let mut lines = gpd.lines();
            assert_eq!(lines.next(), Some("*GPDSpecVersion: \"1.0\""), "{variant:?}");
            assert_eq!(lines.next(), Some("*Include: \"StdNames.gpd\""), "{variant:?}");
            assert_eq!(gpd.matches("*Include:").count(), 1, "{variant:?}");
        }
    }

    #[test]
    fn every_variant_generates_balanced_gpd() {
        for (variant, gpd) in all_gpds() {
            let mut depth = 0i32;
            for c in gpd.chars() {
                match c {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                assert!(depth >= 0, "unbalanced braces in {}", variant.name);
            }
            assert_eq!(depth, 0, "unbalanced braces in {}", variant.name);
            assert!(gpd.contains("*MasterUnits: PAIR"));
            // The only include is Microsoft's standard names (PrintCapabilities).
            assert_eq!(gpd.matches("*Include:").count(), 1);
            assert!(gpd.contains("*Include: \"StdNames.gpd\""));
            assert!(!gpd.contains("*ResourceDLL:"));
        }
    }

    /// Root entries and features Microsoft marks as required in every GPD
    /// ("Root-Level-Only Attributes" and "Standard Features" on
    /// learn.microsoft.com). A missing InputBin made AddPrinter fail with
    /// error 1003 on Windows 11 26H2.
    #[test]
    fn every_variant_has_the_required_gpd_entries() {
        for (variant, gpd) in all_gpds() {
            assert!(
                gpd.starts_with("*GPDSpecVersion: \"1.0\""),
                "GPDSpecVersion must come first in {}",
                variant.name
            );
            for root in ["*PrinterType: ", "*MasterUnits: ", "*ModelName: "] {
                let count = gpd.lines().filter(|l| l.starts_with(root)).count();
                assert_eq!(count, 1, "{root} in {}", variant.name);
            }
            for feature in ["InputBin", "PaperSize", "Resolution"] {
                let header = format!("*Feature: {feature}");
                let count = gpd.lines().filter(|l| *l == header).count();
                assert_eq!(count, 1, "{header} in {}", variant.name);
                let body = gpd
                    .split(&format!("{header}\n{{\n"))
                    .nth(1)
                    .and_then(|rest| rest.split("\n}\n").next())
                    .unwrap_or_default();
                assert!(
                    body.lines().any(|l| l.trim_start().starts_with("*DefaultOption: ")),
                    "{header} has no default in {}",
                    variant.name
                );
                assert!(
                    body.lines().any(|l| l.trim_start().starts_with("*Option: ")),
                    "{header} has no option in {}",
                    variant.name
                );
            }
            assert!(gpd.contains("    *DefaultOption: AUTO\n    *Option: AUTO\n"));
        }
    }

    #[test]
    fn option_names_are_unique_per_feature() {
        let config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        let mut features = config.settings.gpd_features();
        features.extend(config.settings.action_gpd_features());
        for feature in features {
            let mut values: Vec<u32> = feature.options.iter().map(|o| o.value).collect();
            values.sort_unstable();
            values.dedup();
            assert_eq!(
                values.len(),
                feature.options.len(),
                "duplicate options in {}",
                feature.name
            );
        }
    }

    #[test]
    fn names_cannot_inject_gpd_syntax() {
        assert_eq!(quote("a\"b<1B>%c\n"), "\"ab1Bc\"");
    }

    #[test]
    fn gpd_hex_wraps_every_byte() {
        assert_eq!(gpd_hex(&[0x1B, 0x40]), "<1B><40>");
        assert_eq!(gpd_hex(&[]), "");
        assert_eq!(cmd_value(&[]), "\"<>\"");
        assert_eq!(cmd_print_width(576), [0x1D, 0x57, 0x40, 0x02]);
    }

    #[test]
    fn ini_matches_gpd_and_lists_ui_dll() {
        let config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        assert_eq!(config.file_name(), "WRONGTA_80_203.GPD");
        assert_eq!(config.ini_file_name(), "WRONGTA_80_203.INI");
        let ini = generate_ini();
        assert!(ini.contains("[OEMFiles]"));
        assert!(ini.contains("OEMConfigFile1=wrongta_ui.dll"));
    }

    // -- Complete print jobs ------------------------------------------------
    //
    // The tests above look at single commands. These put a whole Windows job
    // together, as UniDrv does from the GPD, and follow it as a printer would.
    // Orders and command meanings come from the GPD reference and the ESC/POS
    // specification; nothing here was compared with a real spool file.

    /// Name, default option and options of every feature.
    fn features(gpd: &str) -> Vec<(String, String, Vec<String>)> {
        let value = |line: &str| line.split_once(": ").unwrap().1.to_string();
        gpd.split("\n*Feature: ")
            .skip(1)
            .map(|block| {
                let body = block.split("\n}\n").next().unwrap();
                let entry = |key: &'static str| body.lines().filter(move |l| l.starts_with(key));
                (
                    body.lines().next().unwrap().to_string(),
                    value(entry("    *DefaultOption: ").next().unwrap()),
                    entry("    *Option: ").map(value).collect(),
                )
            })
            .collect()
    }

    /// Bytes of a job with `pages` pages of two bands and a gap, all options at
    /// their defaults except `chosen` (feature, option).
    fn job(variant: &DriverVariant, gpd: &str, chosen: Option<(&str, &str)>, pages: usize) -> Vec<u8> {
        let mut options: Vec<(String, String)> = features(gpd)
            .into_iter()
            .map(|(feature, default, _)| (feature, default))
            .collect();
        let mut paper = variant.paper_width_mm;
        if let Some((feature, option)) = chosen {
            options.iter_mut().find(|(f, _)| f == feature).unwrap().1 = option.to_string();
            if feature == "PaperSize" {
                paper = option[1..].parse().unwrap();
            }
        }
        // (section, number, bytes) of every command the options select.
        let mut ordered: Vec<(String, u32, Vec<u8>)> = commands(gpd)
            .into_iter()
            .filter(|cmd| match cmd.path.as_slice() {
                [feature, option, _] => options.iter().any(|(f, o)| {
                    *feature == format!("Feature: {f}") && *option == format!("Option: {o}")
                }),
                _ => true,
            })
            .filter_map(|cmd| {
                let (section, number) = cmd.order.as_deref()?.split_once('.')?;
                Some((section.to_string(), number.parse().unwrap(), cmd.bytes()))
            })
            .collect();
        ordered.sort_by_key(|(_, number, _)| *number);
        let section = |name: &str| -> Vec<u8> {
            let of_section = ordered.iter().filter(|(section, ..)| section == name);
            of_section.flat_map(|(_, _, bytes)| bytes.clone()).collect()
        };
        let row_bytes = dots_for(paper, variant.dpi).div_ceil(8) as usize;
        let mut band = CMD_RASTER.to_vec();
        band.extend((row_bytes as u16).to_le_bytes());
        band.extend(u16::from(BAND_ROWS).to_le_bytes());
        // Data that would be commands if a length were wrong.
        band.extend([0x1D, 0x56].repeat(row_bytes * usize::from(BAND_ROWS) / 2));
        let mut out = section("DOC_SETUP");
        for _ in 0..pages {
            out.extend(section("PAGE_SETUP"));
            out.extend(&band);
            out.extend([0x1B, 0x4A, 255, 0x1B, 0x4A, 9]);
            out.extend(&band);
            out.extend(section("PAGE_FINISH"));
        }
        out.extend(section("DOC_FINISH"));
        out
    }

    /// What a printer with a print head of `head` dots does with a job.
    #[derive(Debug, Default, PartialEq, Eq)]
    struct Printed {
        /// Most dots cut off at the right of a raster row.
        clipped: u32,
        cuts: usize,
        /// Dots fed between the last raster and each cut.
        feed_before_cut: Vec<u32>,
        drawer_pulses: usize,
        beeps: usize,
        /// The last command moved paper or cut, so nothing waits in a buffer.
        finished: bool,
    }

    fn print(stream: &[u8], head: u32) -> Result<Printed, String> {
        let mut printed = Printed::default();
        let (mut margin, mut width, mut fed) = (0u32, head, 0u32);
        let mut at = 0;
        while at < stream.len() {
            let rest = &stream[at..];
            let word = |i: usize| -> Result<u32, String> {
                let bytes = rest.get(i..i + 2).ok_or(format!("cut off at {at}"))?;
                Ok(u32::from(u16::from_le_bytes([bytes[0], bytes[1]])))
            };
            printed.finished = false;
            let length = match rest {
                [0x1B, 0x40, ..] => {
                    (margin, width) = (0, head);
                    2
                }
                [0x1D, 0x4C, ..] => {
                    margin = word(2)?;
                    4
                }
                [0x1D, 0x57, ..] => {
                    width = word(2)?;
                    4
                }
                [0x1D, 0x76, 0x30, 0, ..] => {
                    let (row_bytes, rows) = (word(4)?, word(6)?);
                    let area = width.min(head.saturating_sub(margin));
                    // The last byte of a row can hold unused bits.
                    let dots = (row_bytes * 8).saturating_sub(area);
                    printed.clipped = printed.clipped.max(if dots < 8 { 0 } else { dots });
                    fed = 0;
                    8 + (row_bytes * rows) as usize
                }
                [0x1B, 0x4A, n, ..] => {
                    fed += u32::from(*n);
                    printed.finished = true;
                    3
                }
                [0x1D, 0x56, 0 | 1, ..] => {
                    printed.cuts += 1;
                    printed.feed_before_cut.push(fed);
                    printed.finished = true;
                    3
                }
                [0x1B, 0x70, 0 | 1, ..] => {
                    printed.drawer_pulses += 1;
                    5
                }
                [0x1B, 0x42, ..] => {
                    printed.beeps += 1;
                    4
                }
                // Modes: ESC t, ESC M, ESC a, GS B, FS &, FS ., ESC c 5.
                [0x1B, 0x74 | 0x4D | 0x61, ..] | [0x1D, 0x42, ..] => 3,
                [0x1C, 0x26 | 0x2E, ..] => 2,
                [0x1B, 0x63, 0x35, ..] => 4,
                other => {
                    return Err(format!("unknown {:02X?} at {at}", &other[..other.len().min(4)]))
                }
            };
            at += length;
        }
        if at == stream.len() {
            Ok(printed)
        } else {
            Err("the job ends inside a command".into())
        }
    }

    #[test]
    fn a_default_job_prints_its_whole_width_and_cuts_once_per_page() {
        for (variant, gpd) in all_gpds() {
            let head = dots_for(variant.paper_width_mm, variant.dpi);
            for pages in [1, 3] {
                let stream = job(&variant, &gpd, None, pages);
                // Modes of an earlier job must not reach this one.
                assert!(stream.starts_with(&CMD_INIT), "{}", variant.name);
                let feed = feed_mm_to_dots(11, variant.dpi);
                assert_eq!(
                    print(&stream, head),
                    Ok(Printed {
                        cuts: pages,
                        feed_before_cut: vec![feed; pages],
                        finished: true,
                        ..Printed::default()
                    }),
                    "{}",
                    variant.name
                );
            }
        }
    }

    /// Every option of every feature, one at a time.
    #[test]
    fn no_option_breaks_a_job() {
        for (variant, gpd) in all_gpds() {
            let head = dots_for(variant.paper_width_mm, variant.dpi);
            for (feature, _, options) in features(&gpd) {
                for option in &options {
                    let what = format!("{} {feature} {option}", variant.name);
                    let number = || option[1..].parse::<u32>().unwrap();
                    let stream = job(&variant, &gpd, Some((&feature, option)), 2);
                    let printed = print(&stream, head).unwrap_or_else(|e| panic!("{what}: {e}"));
                    let clipped = match feature.as_str() {
                        // Known fault: the page does not get narrower with the
                        // margin, so its right edge is lost. The fix would
                        // change the published GPDs.
                        "LeftMargin" => number(),
                        // Paper wider than the print head.
                        "PaperSize" => dots_for(number(), variant.dpi).saturating_sub(head),
                        _ => 0,
                    };
                    assert_eq!(printed.clipped, clipped, "{what}");
                    let cuts = match option.as_str() {
                        "NoCut" => 0,
                        "AfterDocument" => 1,
                        _ => 2,
                    };
                    assert_eq!(printed.cuts, cuts, "{what}");
                    let pulses = usize::from(feature == "CashDrawer" && number() != 0);
                    assert_eq!(printed.drawer_pulses, pulses, "{what}");
                    let beeps = usize::from(feature == "Buzzer" && number() != 0);
                    assert_eq!(printed.beeps, beeps, "{what}");
                }
            }
        }
    }

    #[test]
    fn the_job_reader_notices_broken_jobs() {
        assert!(print(&[0x1F, 0x77], 576).is_err());
        assert!(print(&[0x1D, 0x57, 0x40], 576).is_err());
        assert!(print(&[0x1D, 0x76, 0x30, 0, 72, 0, 24, 0, 0], 576).is_err());
        let narrow = [0x1D, 0x57, 0x80, 0x01, 0x1D, 0x76, 0x30, 0, 72, 0, 0, 0];
        assert_eq!(print(&narrow, 576).unwrap().clipped, 576 - 384);
    }
}
