//! `driver`: the generated Windows driver data.

use crate::cli::DriverAction;
use crate::error::Outcome;
use crate::output::{self, out};

pub(crate) fn driver_command(action: &DriverAction) -> Outcome {
    match action {
        DriverAction::Gpd { paper, dpi, file } => {
            let variant = rongta_driver::DRIVER_VARIANTS
                .iter()
                .find(|v| v.paper_width_mm == *paper && v.dpi == *dpi)
                .ok_or_else(|| {
                    format!("no driver variant for {paper} mm at {dpi} dpi (see `driver models`)")
                })?;
            let gpd = rongta_driver::generate_gpd(&rongta_driver::GpdConfig::for_variant(variant));
            match file {
                Some(path) => {
                    std::fs::write(path, gpd).map_err(|e| format!("cannot write {path}: {e}"))?;
                    out!("wrote {path}");
                }
                None => output::raw(gpd.as_bytes()),
            }
            Ok(())
        }
        DriverAction::Models => {
            for model in rongta_driver::MODELS {
                out!(
                    "{:<10} {:>3} mm  {} dpi",
                    model.name, model.paper_width_mm, model.dpi
                );
            }
            out!("");
            for variant in rongta_driver::DRIVER_VARIANTS {
                out!(
                    "{:<32} {:>3} mm  {} dpi  {} dots",
                    variant.name, variant.paper_width_mm, variant.dpi, variant.max_dots
                );
            }
            Ok(())
        }
    }
}
