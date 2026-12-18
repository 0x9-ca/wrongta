//! Known Rongta printer models and the driver variants they use.

use rongta_usb::UsbPrinter;

/// One physical model family from the vendor driver package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    /// Name as reported by the printer or the vendor GPD.
    pub name: &'static str,
    /// Other spellings found in IEEE-1284 ID strings.
    pub aliases: &'static [&'static str],
    pub paper_width_mm: u32,
    pub dpi: u32,
}

impl Model {
    pub fn matches(&self, name: &str) -> bool {
        let name = name.trim().to_ascii_lowercase();
        if name == self.name.to_ascii_lowercase() {
            return true;
        }
        self.aliases.iter().any(|alias| {
            let alias = alias.to_ascii_lowercase();
            let mut start = 0;
            while let Some(pos) = name[start..].find(&alias) {
                let end = start + pos + alias.len();
                // "rp80" must not match inside "rp807".
                let next_is_digit = name[end..]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit());
                if !next_is_digit {
                    return true;
                }
                start = end;
            }
            false
        })
    }
}

/// Models documented in `docs/reverse-engineering.md`.
pub const MODELS: &[Model] = &[
    Model {
        name: "RP58",
        aliases: &["rp58"],
        paper_width_mm: 58,
        dpi: 203,
    },
    Model {
        name: "RP76",
        aliases: &["rp76"],
        paper_width_mm: 76,
        dpi: 203,
    },
    Model {
        name: "RP76III",
        aliases: &["rp76iii", "rp76 iii"],
        paper_width_mm: 76,
        dpi: 203,
    },
    Model {
        name: "RP80",
        aliases: &["rp80", "rp8"],
        paper_width_mm: 80,
        dpi: 203,
    },
    Model {
        name: "RP807",
        aliases: &["rp807"],
        paper_width_mm: 80,
        dpi: 180,
    },
    Model {
        name: "58Normal",
        aliases: &["58normal", "58 normal"],
        paper_width_mm: 58,
        dpi: 203,
    },
    Model {
        name: "80Normal",
        aliases: &["80normal", "80 normal"],
        paper_width_mm: 80,
        dpi: 203,
    },
];

/// The default when the model cannot be identified.
pub const GENERIC_MODEL: Model = Model {
    name: "Generic",
    aliases: &[],
    paper_width_mm: 80,
    dpi: 203,
};

/// Identify a model from a model string.
pub fn find_model(name: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.matches(name))
}

/// Identify a printer from its IEEE-1284 model/description.
pub fn model_for_printer(printer: &UsbPrinter) -> Model {
    printer
        .model
        .as_deref()
        .and_then(find_model)
        .or_else(|| printer.manufacturer.as_deref().and_then(find_model))
        .copied()
        .unwrap_or(GENERIC_MODEL)
}

/// A driver installed for one paper width and dot density.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverVariant {
    pub name: &'static str,
    pub paper_width_mm: u32,
    pub dpi: u32,
    /// Printable width in dots (paper width minus margins, rounded down to a
    /// multiple of 8).
    pub max_dots: u32,
}

impl DriverVariant {
    pub fn for_model(model: &Model) -> &'static DriverVariant {
        DRIVER_VARIANTS
            .iter()
            .find(|v| v.paper_width_mm == model.paper_width_mm && v.dpi == model.dpi)
            .unwrap_or(&DRIVER_VARIANTS[2])
    }
}

/// All combinations shipped by the vendor tree.
pub const DRIVER_VARIANTS: &[DriverVariant] = &[
    DriverVariant {
        name: "Rongta Receipt 58mm",
        paper_width_mm: 58,
        dpi: 203,
        max_dots: 384,
    },
    DriverVariant {
        name: "Rongta Receipt 76mm",
        paper_width_mm: 76,
        dpi: 203,
        max_dots: 512,
    },
    DriverVariant {
        name: "Rongta Receipt 80mm",
        paper_width_mm: 80,
        dpi: 203,
        max_dots: 576,
    },
    DriverVariant {
        name: "Rongta Receipt 80mm 180dpi",
        paper_width_mm: 80,
        dpi: 180,
        max_dots: 512,
    },
];

/// Name of the Windows queue created for a printer.
pub fn queue_name(printer: &UsbPrinter) -> String {
    let model = printer.model.clone().unwrap_or_else(|| "Rongta".into());
    let suffix = printer.serial.clone().unwrap_or_else(|| printer.id.token());
    let raw = format!("Rongta {model} ({suffix})");
    // Queue names may not contain these characters.
    raw.chars()
        .map(|c| {
            if matches!(c, '\\' | ',' | ';' | '=') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

/// Printable width in mm for a roll width (the head is narrower than the roll).
pub fn printable_mm(paper_width_mm: u32) -> u32 {
    match paper_width_mm {
        58 => 48,
        76 => 64,
        _ => 72,
    }
}

/// Printable width in dots for a paper width at a given dpi.
pub fn dots_for(paper_width_mm: u32, dpi: u32) -> u32 {
    let dots = (printable_mm(paper_width_mm) as f64 * dpi as f64 / 25.4) as u32;
    (dots + 4) & !7
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_usb::DeviceId;

    #[test]
    fn identifies_vendor_models() {
        assert_eq!(find_model("RP80").unwrap().paper_width_mm, 80);
        assert_eq!(find_model("RP807").unwrap().dpi, 180);
        assert_eq!(find_model("RP58").unwrap().paper_width_mm, 58);
        assert!(find_model("unknown").is_none());
    }

    #[test]
    fn every_variant_has_a_model() {
        for variant in DRIVER_VARIANTS {
            assert!(MODELS
                .iter()
                .any(|m| m.paper_width_mm == variant.paper_width_mm && m.dpi == variant.dpi));
        }
    }

    #[test]
    fn queue_names_are_readable_and_sanitized() {
        let mut printer = UsbPrinter {
            id: DeviceId::Serial("A=1".into()),
            path: String::new(),
            instance: String::new(),
            vid: 0x0dd4,
            pid: 0x0285,
            manufacturer: Some("Rongta".into()),
            model: Some("RP80".into()),
            serial: Some("A=1".into()),
            port_name: String::new(),
        };
        assert_eq!(queue_name(&printer), "Rongta RP80 (A_1)");
        printer.serial = None;
        assert!(queue_name(&printer).starts_with("Rongta RP80 (SN-A_1)"));
    }

    #[test]
    fn dot_widths_match_the_vendor_gpd() {
        assert_eq!(dots_for(80, 203), 576);
        assert_eq!(dots_for(80, 180), 512);
        assert_eq!(dots_for(76, 203), 512);
        assert_eq!(dots_for(58, 203), 384);
    }
}
