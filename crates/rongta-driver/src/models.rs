//! Known Rongta printer models and the driver variants they use.

use rongta_usb::{DeviceId, UsbPrinter};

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

/// Longest model part of a queue name (characters).
const MAX_QUEUE_MODEL_LEN: usize = 40;
/// Longest identity part of a queue name (characters).
const MAX_QUEUE_SUFFIX_LEN: usize = 64;
/// Longest queue name produced by [`queue_name`] and [`unique_queue_name`]
/// (characters). Well below the spooler's limit for printer names
/// (`MAX_PATH` including a server prefix), leaving room for a ` (n)` suffix.
pub const MAX_QUEUE_NAME_LEN: usize = 128;

/// Reduce a device-supplied string to characters that are safe in a queue
/// name: ASCII letters and digits plus ` - _ . + # ( )`. Everything else
/// (backslashes and commas, which the spooler rejects, `&` mnemonics,
/// control, format and bidirectional characters, look-alike Unicode) becomes
/// `_`; runs of whitespace collapse to one space. The result is trimmed and
/// at most `max` characters long.
fn sanitize_name_part(raw: &str, max: usize) -> String {
    let mut out = String::new();
    let mut last_space = true;
    for c in raw.chars() {
        let c = if c.is_whitespace() {
            ' '
        } else if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '#' | '(' | ')')
        {
            c
        } else {
            '_'
        };
        if c == ' ' {
            if last_space {
                continue;
            }
            last_space = true;
        } else {
            last_space = false;
        }
        out.push(c);
        if out.chars().count() >= max {
            break;
        }
    }
    out.trim().to_string()
}

/// Name of the Windows queue created for a printer:
/// `Rongta <model> (<serial or device token>)`.
///
/// The model and serial come from the device's IEEE-1284 ID, so they are
/// untrusted: both are sanitized (see [`sanitize_name_part`]) and bounded,
/// and the whole name is at most [`MAX_QUEUE_NAME_LEN`] characters. When the
/// serial cannot identify the device (none reported, or shared with another
/// connected printer) the device token of its port name is used instead, so
/// two printers never get the same base name.
pub fn queue_name(printer: &UsbPrinter) -> String {
    let model = printer
        .model
        .as_deref()
        .map(|m| sanitize_name_part(m, MAX_QUEUE_MODEL_LEN))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| "Rongta".to_string());
    let suffix = match &printer.id {
        DeviceId::Serial(serial) if !printer.serial_conflict => serial.clone(),
        id => id.token(),
    };
    let mut suffix = sanitize_name_part(&suffix, MAX_QUEUE_SUFFIX_LEN);
    if suffix.is_empty() {
        suffix = sanitize_name_part(&printer.id.token(), MAX_QUEUE_SUFFIX_LEN);
    }
    let name = format!("Rongta {model} ({suffix})");
    name.chars().take(MAX_QUEUE_NAME_LEN).collect()
}

/// `base`, or `base (2)`, `base (3)`, ... : the first name that is not in
/// `existing` (compared case-insensitively, as the spooler does).
pub fn unique_queue_name(base: &str, existing: &[String]) -> String {
    let taken = |name: &str| {
        existing
            .iter()
            .any(|e| e.to_lowercase() == name.to_lowercase())
    };
    if !taken(base) {
        return base.to_string();
    }
    (2u32..)
        .map(|n| format!("{base} ({n})"))
        .find(|name| !taken(name))
        .expect("an unbounded range always yields a free name")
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

    fn printer(model: Option<&str>, serial: Option<&str>, instance: &str) -> UsbPrinter {
        let mut text = String::from("MFG:Rongta;");
        if let Some(model) = model {
            text.push_str(&format!("MDL:{model};"));
        }
        if let Some(serial) = serial {
            text.push_str(&format!("SN:{serial};"));
        }
        let id = rongta_usb::Ieee1284Id::parse(&text);
        UsbPrinter::new(String::new(), instance.into(), 0x0dd4, 0x0285, Some(&id))
    }

    #[test]
    fn queue_names_are_readable_and_sanitized() {
        let p = printer(Some("RP80"), Some("A1B2"), r"USB\VID_0DD4&PID_0285\1");
        assert_eq!(queue_name(&p), "Rongta RP80 (A1B2)");

        let p = printer(Some("RP80"), None, r"USB\VID_0DD4&PID_0285\5&2a5d1e1&0&2");
        let name = queue_name(&p);
        assert!(name.starts_with("Rongta RP80 (ID-"), "{name}");
        assert!(!name.contains('&') && !name.contains('\\'), "{name}");

        let p = printer(Some("RP=80,x\\y"), Some("S"), "i");
        assert_eq!(queue_name(&p), "Rongta RP_80_x_y (S)");
    }

    #[test]
    fn queue_names_drop_unicode_tricks_and_are_bounded() {
        let p = printer(
            Some("RP80\u{202E}gnp.exe  \u{200B}x"),
            Some("A\u{0430}B"),
            "i",
        );
        let name = queue_name(&p);
        assert!(name.is_ascii(), "{name}");
        // The look-alike serial gets the hash suffix of its sanitized identity.
        assert!(name.starts_with("Rongta RP80_gnp.exe _x (A_B_"), "{name}");

        let long = "M".repeat(300);
        let p = printer(Some(&long), Some(&"9".repeat(250)), "i");
        let name = queue_name(&p);
        assert!(name.chars().count() <= MAX_QUEUE_NAME_LEN, "{}", name.len());
        assert!(name.starts_with(&format!("Rongta {}", "M".repeat(MAX_QUEUE_MODEL_LEN))));

        let p = printer(Some("  "), Some("1"), "i");
        assert_eq!(queue_name(&p), "Rongta Rongta (1)");
    }

    #[test]
    fn shared_serials_fall_back_to_the_device_token() {
        let mut a = printer(Some("RP80"), Some("SAME"), "inst-a");
        let mut b = printer(Some("RP80"), Some("SAME"), "inst-b");
        for p in [&mut a, &mut b] {
            p.serial_conflict = true;
            p.id = p.instance_id();
        }
        assert_ne!(queue_name(&a), queue_name(&b));
        assert!(queue_name(&a).contains("ID-inst-a"), "{}", queue_name(&a));
    }

    #[test]
    fn unique_names_skip_taken_ones_case_insensitively() {
        let existing = vec![
            "Rongta RP80 (A)".to_string(),
            "rongta rp80 (a) (2)".to_string(),
        ];
        assert_eq!(
            unique_queue_name("Rongta RP80 (A)", &existing),
            "Rongta RP80 (A) (3)"
        );
        assert_eq!(
            unique_queue_name("Rongta RP58 (A)", &existing),
            "Rongta RP58 (A)"
        );
    }

    #[test]
    fn dot_widths_match_the_vendor_gpd() {
        assert_eq!(dots_for(80, 203), 576);
        assert_eq!(dots_for(80, 180), 512);
        assert_eq!(dots_for(76, 203), 512);
        assert_eq!(dots_for(58, 203), 384);
    }
}
