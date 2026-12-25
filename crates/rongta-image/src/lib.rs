//! Image files as dots for the printer, shared by the GUI and the CLI.
//!
//! * [`logo`] decodes image files and converts them to dots.
//! * [`ImageOptions`] are the choices for that: size, rotation, brightness
//!   and [`Dither`] for photos.
//! * [`Raster`] is the result, for a preview, for printing and for the
//!   printer's memory.
//! * [`stored_logos`] edits the list of logos for the printer's memory and
//!   keeps a copy of the last upload on this PC.

mod dither;
pub mod logo;
mod options;
mod raster;
pub mod stored_logos;

/// What [`logo::load`] returns, for callers that keep the picture while its
/// options change.
pub use image::DynamicImage;
pub use options::{Dither, Fit, ImageOptions, Rotation};
pub use raster::{Raster, RasterWarning};

#[cfg(test)]
mod test_dir;
