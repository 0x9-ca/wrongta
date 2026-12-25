//! `driver`: the generated Windows driver data.

use crate::cli::DriverAction;
use crate::error::{Failure, Outcome};
use crate::json::{object, Json};
use crate::output::{self, note, out};

#[cfg(not(windows))]
fn installed() -> Outcome {
    Err("printer drivers are only installed on Windows".into())
}

#[cfg(windows)]
fn installed() -> Outcome {
    let drivers = rongta_driver::install::installed_rongta_drivers()?;
    if drivers.is_empty() {
        out!("no Rongta Receipt driver is installed");
    }
    let mut list = Vec::new();
    for driver in &drivers {
        out!("{}  ({})", driver.name, driver.review.summary());
        if driver.queues.is_empty() {
            out!("  no queue uses it");
        }
        for queue in &driver.queues {
            out!("  queue: {queue}");
        }
        let differences: Vec<String> =
            driver.review.differences().iter().map(|d| d.text.clone()).collect();
        for difference in &differences {
            out!("  {difference}");
        }
        list.push(object! {
            "name" => &driver.name,
            "summary" => driver.review.summary(),
            "usable" => driver.review.is_usable(),
            "queues" => driver.queues.clone(),
            "differences" => differences,
        });
    }
    output::document(object! { "drivers" => list });
    Ok(())
}

pub(crate) fn driver_command(action: &DriverAction) -> Outcome {
    match action {
        DriverAction::List => installed(),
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
                    note!("wrote {path}");
                    output::document(object! { "file" => path });
                }
                None if output::json() => {
                    return Err(Failure::usage(
                        "--json cannot be used here without --file: both write to stdout",
                    ))
                }
                None => output::raw(gpd.as_bytes()),
            }
            Ok(())
        }
        DriverAction::Models => {
            let models: Vec<Json> = rongta_driver::MODELS
                .iter()
                .map(|m| {
                    object! {
                        "name" => m.name, "paper_width_mm" => m.paper_width_mm, "dpi" => m.dpi,
                    }
                })
                .collect();
            let drivers: Vec<Json> = rongta_driver::DRIVER_VARIANTS
                .iter()
                .map(|v| {
                    object! {
                        "name" => v.name, "paper_width_mm" => v.paper_width_mm, "dpi" => v.dpi,
                        "dots" => v.max_dots,
                    }
                })
                .collect();
            output::document(object! { "models" => models, "drivers" => drivers });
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
