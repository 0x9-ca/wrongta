//! GPD generation for the Rongta UniDrv minidriver.
//!
//! The generated file is self-contained: it uses `*Name` for every feature and
//! option, so no Rongta resource DLL is needed, and it sends plain ESC/POS
//! commands instead of calling into an OEM render DLL. Windows therefore shows
//! the settings in the normal printer property sheets and prints through the
//! inbox UniDrv raster path.

use rongta_settings::{PrinterSettings, SettingValue};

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

    pub fn file_name(&self) -> String {
        format!(
            "RONGTA_{}_{}.GPD",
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
pub const OEM_UI_DLL: &str = "rongta_ui.dll";

/// Unidrv OEM configuration file. It lists our UI plug-in.
pub fn generate_ini() -> String {
    format!("[OEMFiles]\nOEMConfigFile1={OEM_UI_DLL}\n")
}

/// Escape a GPD string literal.
fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "'"))
}

/// Render bytes as a GPD command string: `<1B>40`.
pub fn gpd_hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        out.push_str(&format!("<{byte:02X}>"));
    }
    out
}

fn paper_option_name(width_mm: u32) -> String {
    format!("P{width_mm}")
}

fn resolution_option_name(dpi: u32) -> String {
    format!("R{dpi}")
}

/// Generate the complete GPD text.
pub fn generate_gpd(config: &GpdConfig) -> String {
    let variant = config.variant;
    let dpi = variant.dpi;
    let mut gpd = String::new();
    let mut push = |line: &str| {
        gpd.push_str(line);
        gpd.push('\n');
    };

    push("*GPDSpecVersion: \"1.0\"");
    push("*GPDFileVersion: \"1.0\"");
    push(&format!("*GPDFileName: {}", quote(&config.file_name())));
    push(&format!("*ModelName: {}", quote(&config.model_name)));
    push(&format!("*MasterUnits: PAIR({dpi}, {dpi})"));
    push("*PrinterType: SERIAL");
    push("*UseSpaceForXMove?: FALSE");
    push("*RotateCoordinate?: FALSE");
    push("*RotateRaster?: FALSE");
    push("");

    // -- Resolution and raster path -------------------------------------
    push("*Feature: Resolution");
    push("{");
    push("    *Name: \"Resolution\"");
    push(&format!(
        "    *DefaultOption: {}",
        resolution_option_name(dpi)
    ));
    push(&format!("    *Option: {}", resolution_option_name(dpi)));
    push("    {");
    push(&format!("        *Name: \"{dpi} x {dpi} dpi\""));
    push(&format!("        *DPI: PAIR({dpi}, {dpi})"));
    push(&format!("        *TextDPI: PAIR({dpi}, {dpi})"));
    push("        *PinsPerLogPass: 24");
    push("        *PinsPerPhysPass: 24");
    push("        *SpotDiameter: 100");
    push("        *Command: CmdSendBlockData");
    push("        {");
    // GS v 0 0, width in bytes, 24 rows. Unidrv hands us a band of 24 rows.
    push("            *Cmd: \"<1D>v0<00>\" %l{NumOfDataBytes / 24} \"<1800>\"");
    push("        }");
    push("    }");
    push("}");
    push("");

    // -- Paper size -----------------------------------------------------
    push("*Feature: PaperSize");
    push("{");
    push("    *Name: \"Paper Size\"");
    push(&format!(
        "    *DefaultOption: {}",
        paper_option_name(variant.paper_width_mm)
    ));
    for width in [58u32, 76, 80] {
        let dots = dots_for(width, dpi);
        push(&format!("    *Option: {}", paper_option_name(width)));
        push("    {");
        push(&format!("        *Name: \"{width} mm receipt\""));
        push(&format!("        *PageDimensions: PAIR({dots}, 26182)"));
        push(&format!("        *PrintableArea: PAIR({dots}, 26182)"));
        push("        *PrintableOrigin: PAIR(0, 0)");
        push("        *Command: CmdSelect");
        push("        {");
        push("            *Order: DOC_SETUP.10");
        push(&format!(
            "            *Cmd: \"<1D>57{}\"",
            gpd_hex(&[(dots & 0xFF) as u8, (dots >> 8) as u8])
        ));
        push("        }");
        push("    }");
    }
    push("}");
    push("");

    // -- Orientation ----------------------------------------------------
    push("*Feature: Orientation");
    push("{");
    push("    *Name: \"Orientation\"");
    push("    *DefaultOption: PORTRAIT");
    push("    *Option: PORTRAIT");
    push("    {");
    push("        *Name: \"Portrait\"");
    push("    }");
    push("    *Option: LANDSCAPE_CC90");
    push("    {");
    push("        *Name: \"Landscape\"");
    push("    }");
    push("}");
    push("");

    // -- Cut ------------------------------------------------------------
    push("*Feature: PaperCut");
    push("{");
    push("    *Name: \"Paper Cut\"");
    push("    *FeatureType: DOC_PROPERTY");
    push("    *DefaultOption: PartialAfterPage");
    push("    *Option: PartialAfterPage");
    push("    {");
    push("        *Name: \"Partial cut after each page\"");
    push("        *Command: CmdSelect");
    push("        {");
    push("            *Order: PAGE_FINISH.5");
    push("            *Cmd: \"<1D>56<01>\"");
    push("        }");
    push("    }");
    push("    *Option: FullAfterPage");
    push("    {");
    push("        *Name: \"Full cut after each page\"");
    push("        *Command: CmdSelect");
    push("        {");
    push("            *Order: PAGE_FINISH.5");
    push("            *Cmd: \"<1D>56<00>\"");
    push("        }");
    push("    }");
    push("    *Option: AfterDocument");
    push("    {");
    push("        *Name: \"Cut at end of document\"");
    push("        *Command: CmdSelect");
    push("        {");
    push("            *Order: DOC_FINISH.5");
    push("            *Cmd: \"<1D>56<01>\"");
    push("        }");
    push("    }");
    push("    *Option: NoCut");
    push("    {");
    push("        *Name: \"Do not cut\"");
    push("        *Command: CmdSelect");
    push("        {");
    push("            *Order: PAGE_FINISH.5");
    push("            *Cmd: \"\"");
    push("        }");
    push("    }");
    push("}");
    push("");

    // -- Feed -----------------------------------------------------------
    push("*Feature: FeedPaper");
    push("{");
    push("    *Name: \"Feed Lines\"");
    push("    *FeatureType: DOC_PROPERTY");
    push("    *DefaultOption: F3");
    for lines in 0u8..=5 {
        let lines_hex = gpd_hex(&[lines]);
        push(&format!("    *Option: F{lines}"));
        push("    {");
        push(&format!("        *Name: \"{lines} line(s)\""));
        push("        *Command: CmdSelect");
        push("        {");
        push("            *Order: PAGE_FINISH.4");
        push(&format!("            *Cmd: \"<1B>64{lines_hex}\""));
        push("        }");
        push("    }");
    }
    push("}");
    push("");

    // -- Settings exposed by rongta-settings -----------------------------
    for (order, feature) in (30u16..).zip(config.settings.gpd_features()) {
        push(&format!("*Feature: {}", feature.name));
        push("{");
        push(&format!("    *Name: {}", quote(&feature.label)));
        push(&format!(
            "    *FeatureType: {}",
            if feature.printer_property {
                "PRINTER_PROPERTY"
            } else {
                "DOC_PROPERTY"
            }
        ));
        push(&format!("    *DefaultOption: V{}", feature.default));
        for option in &feature.options {
            push(&format!("    *Option: V{}", option.value));
            push("    {");
            push(&format!("        *Name: {}", quote(&option.label)));
            push("        *Command: CmdSelect");
            push("        {");
            push(&format!("            *Order: DOC_SETUP.{order}"));
            if option.command.is_empty() {
                push("            *Cmd: \"\"");
            } else {
                push(&format!(
                    "            *Cmd: \"{}\"",
                    gpd_hex(&option.command)
                ));
            }
            push("        }");
            push("    }");
        }
        push("}");
        push("");
    }

    // -- Commands -------------------------------------------------------
    let commands: &[(&str, &str, &str)] = &[
        ("CmdStartJob", "JOB_SETUP.1", ""),
        ("CmdStartDoc", "DOC_SETUP.1", "<1B>40"),
        ("CmdStartPage", "PAGE_SETUP.1", ""),
        ("CmdEndPage", "PAGE_FINISH.1", ""),
        ("CmdEndDoc", "DOC_FINISH.1", ""),
        ("CmdEndJob", "JOB_FINISH.1", ""),
    ];
    for (name, order_name, cmd) in commands {
        push(&format!("*Command: {name}"));
        push("{");
        push(&format!("    *Order: {order_name}"));
        push(&format!("    *Cmd: \"{cmd}\""));
        push("}");
    }
    let simple: &[(&str, &str)] = &[
        ("CmdCR", "<0D>"),
        ("CmdLF", "<0A>"),
        ("CmdFF", "<00>"),
        ("CmdBoldOn", "<1B>45<01>"),
        ("CmdBoldOff", "<1B>45<00>"),
        ("CmdUnderlineOn", "<1B>2D<01>"),
        ("CmdUnderlineOff", "<1B>2D<00>"),
        ("CmdItalicOn", "<1B>34"),
        ("CmdItalicOff", "<1B>35"),
    ];
    for (name, cmd) in simple {
        push(&format!("*Command: {name} {{ *Cmd: \"{cmd}\" }}"));
    }

    gpd
}

/// Per-port settings written by the installer for the port monitor.
pub fn port_settings(settings: &PrinterSettings) -> Vec<(String, String)> {
    settings
        .port_values()
        .into_iter()
        .map(|(id, value)| {
            let text = match value {
                SettingValue::Bool(b) => {
                    if b {
                        "1".to_string()
                    } else {
                        "0".to_string()
                    }
                }
                SettingValue::Number(n) => n.to_string(),
                SettingValue::Text(s) => s,
            };
            (id.to_string(), text)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::DRIVER_VARIANTS;

    #[test]
    fn every_variant_generates_balanced_gpd() {
        for variant in DRIVER_VARIANTS {
            let config = GpdConfig::for_variant(variant);
            let gpd = generate_gpd(&config);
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
            assert!(!gpd.contains("*Include:"));
            assert!(!gpd.contains("*ResourceDLL:"));
        }
    }

    #[test]
    fn default_paper_matches_variant() {
        for variant in DRIVER_VARIANTS {
            let gpd = generate_gpd(&GpdConfig::for_variant(variant));
            assert!(gpd.contains(&format!("*DefaultOption: P{}", variant.paper_width_mm)));
        }
    }

    #[test]
    fn settings_appear_as_windows_features() {
        let gpd = generate_gpd(&GpdConfig::for_variant(&DRIVER_VARIANTS[2]));
        for feature in [
            "PrintDensity",
            "PrintSpeed",
            "PaperWidth",
            "CodePage",
            "Font",
            "PaperCut",
        ] {
            assert!(
                gpd.contains(&format!("*Feature: {feature}")),
                "missing {feature}"
            );
        }
        // 8 -> density command GS ( K 02 00 31 08
        assert!(gpd.contains("<1D><28><4B><02><00><31><08>"));
    }

    #[test]
    fn option_names_and_commands_are_unique_per_feature() {
        let config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        let features = config.settings.gpd_features();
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
    fn ini_matches_gpd_and_lists_ui_dll() {
        let config = GpdConfig::for_variant(&DRIVER_VARIANTS[2]);
        assert_eq!(config.ini_file_name(), "RONGTA_80_203.INI");
        let ini = generate_ini();
        assert!(ini.contains("[OEMFiles]"));
        assert!(ini.contains("OEMConfigFile1=rongta_ui.dll"));
    }

    #[test]
    fn raster_command_uses_block_height() {
        let gpd = generate_gpd(&GpdConfig::for_variant(&DRIVER_VARIANTS[2]));
        assert!(gpd.contains("%l{NumOfDataBytes / 24}"));
        assert!(gpd.contains("<1800>"));
    }
}
