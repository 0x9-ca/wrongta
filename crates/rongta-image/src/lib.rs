//! What the GUI and the CLI both read from files of the user: images as dots
//! for the printer, and the values of receipts. The printer property page
//! needs none of it, so its DLL does not link this crate.
//!
//! * [`logo`] decodes image files and converts them to dots.
//! * [`ImageOptions`] are the choices for that: size, rotation, brightness
//!   and [`Dither`] for photos.
//! * [`Raster`] is the result, for a preview, for printing and for the
//!   printer's memory.
//! * [`stored_logos`] edits the list of logos for the printer's memory and
//!   keeps a copy of the last upload on this PC.
//! * [`values`] reads the JSON and CSV files for receipt templates.
//! * [`files`] reads text files and finds the pictures of a template.

mod dither;
pub mod files;
pub mod logo;
mod options;
mod raster;
pub mod stored_logos;
pub mod values;

/// What [`logo::load`] returns, for callers that keep the picture while its
/// options change.
pub use image::DynamicImage;
pub use options::{Dither, Fit, ImageOptions, Rotation};
pub use raster::{Raster, RasterWarning};

#[cfg(test)]
mod test_dir;
