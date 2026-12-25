//! The choices for converting an image to dots.

use std::fmt;
use std::str::FromStr;

use crate::logo::max_width_dots;

/// How [`logo::convert`](crate::logo::convert) turns an image into dots.
///
/// The default suits logos and other line art: an image that is too wide is
/// scaled down, and every dot is black or white by its own shade alone, so
/// edges stay sharp. Photos need a [`Dither`] that mixes dots.
///
/// The steps run in the order of the fields after `max_width`: the image is
/// inverted and put on white paper, trimmed, rotated, scaled, adjusted and
/// finally dithered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageOptions {
    /// Printable width of the paper in dots. The result is never wider.
    /// Values outside 8 to 1024 are taken as the nearest of these limits.
    pub max_width: u32,
    /// Swap dark and light. Transparent areas stay white, so this prints a
    /// white logo on a transparent background as a black one.
    pub invert: bool,
    /// Cut off the white margins around the picture.
    pub trim: bool,
    /// Turn the image, for example to print a banner along the paper.
    pub rotate: Rotation,
    /// The size on paper.
    pub fit: Fit,
    /// -100 to 100: makes the shades between black and white darker or
    /// lighter. Black stays black, and paper stays white. Values beyond the
    /// range count as its ends, as for `contrast`.
    pub brightness: i32,
    /// -100 to 100: positive values push the shades apart, and 100 leaves
    /// only black and white. Negative values turn dark areas into grey, which
    /// needs a [`Dither`] that can show grey. Paper stays white.
    pub contrast: i32,
    /// How shades become dots.
    pub dither: Dither,
}

impl ImageOptions {
    /// The defaults for a paper width in dots.
    pub fn for_dots(max_width: u32) -> Self {
        Self {
            max_width,
            invert: false,
            trim: false,
            rotate: Rotation::None,
            fit: Fit::Shrink,
            brightness: 0,
            contrast: 0,
            dither: Dither::default(),
        }
    }

    /// The defaults for a paper width in millimetres on a 203 dpi printer.
    pub fn for_paper(paper_width_mm: u32) -> Self {
        Self::for_dots(max_width_dots(paper_width_mm))
    }
}

/// The defaults for 80 mm paper.
impl Default for ImageOptions {
    fn default() -> Self {
        Self::for_paper(80)
    }
}

/// The size of an image on paper. The proportions are always kept.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    /// One dot per pixel, scaled down only if the paper is too narrow.
    #[default]
    Shrink,
    /// As wide as the paper, scaled up if necessary.
    Fill,
    /// This many dots wide, but at least one and no more than fit on the
    /// paper.
    Width(u32),
    /// One dot per pixel, or an error if the paper is too narrow. For images
    /// that another program has already dithered, because scaling ruins the
    /// pattern.
    Exact,
}

/// A rotation by quarter turns, clockwise.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rotation {
    #[default]
    None,
    Quarter,
    Half,
    ThreeQuarters,
}

impl Rotation {
    /// The rotation for 0, 90, 180 or 270 degrees clockwise.
    pub fn from_degrees(degrees: u32) -> Option<Self> {
        match degrees {
            0 => Some(Self::None),
            90 => Some(Self::Quarter),
            180 => Some(Self::Half),
            270 => Some(Self::ThreeQuarters),
            _ => None,
        }
    }

    pub fn degrees(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Quarter => 90,
            Self::Half => 180,
            Self::ThreeQuarters => 270,
        }
    }
}

/// How shades of grey become black and white dots.
///
/// As text: `threshold` or `threshold:100`, `floyd-steinberg`, `atkinson` and
/// `ordered`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dither {
    /// Shades below the given one print black and all others white, from 0
    /// (black) to 255 (white). Best for logos, text and drawings. A higher
    /// threshold prints more.
    Threshold(u8),
    /// Error diffusion after Floyd and Steinberg. Shows the shades of photos
    /// most evenly.
    FloydSteinberg,
    /// Error diffusion after Atkinson. Spreads only three quarters of the
    /// error, which keeps light areas clean and gives more contrast.
    Atkinson,
    /// A regular 8 x 8 pattern (Bayer). Coarser, but even areas stay even.
    Ordered,
}

/// The threshold in the middle, as in version 0.4.0.
impl Default for Dither {
    fn default() -> Self {
        Self::Threshold(128)
    }
}

impl fmt::Display for Dither {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Threshold(level) => write!(f, "threshold:{level}"),
            Self::FloydSteinberg => f.write_str("floyd-steinberg"),
            Self::Atkinson => f.write_str("atkinson"),
            Self::Ordered => f.write_str("ordered"),
        }
    }
}

impl FromStr for Dither {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        match text {
            "threshold" => return Ok(Self::default()),
            "floyd-steinberg" => return Ok(Self::FloydSteinberg),
            "atkinson" => return Ok(Self::Atkinson),
            "ordered" => return Ok(Self::Ordered),
            _ => {}
        }
        // Nothing is darker than 0, so that threshold would always be blank.
        text.strip_prefix("threshold:")
            .and_then(|level| level.parse().ok())
            .filter(|level| *level > 0)
            .map(Self::Threshold)
            .ok_or_else(|| {
                format!(
                    "unknown conversion {text:?}; use threshold, threshold:1 to threshold:255, \
                     floyd-steinberg, atkinson or ordered"
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dither_names_can_be_read_back() {
        for dither in [
            Dither::Threshold(1),
            Dither::Threshold(255),
            Dither::FloydSteinberg,
            Dither::Atkinson,
            Dither::Ordered,
        ] {
            assert_eq!(dither.to_string().parse(), Ok(dither));
        }
        assert_eq!("threshold".parse(), Ok(Dither::Threshold(128)));
        for bad in [
            "",
            "fs",
            "threshold:",
            "threshold:0",
            "threshold:256",
            "ordered:3",
        ] {
            let error = bad.parse::<Dither>().unwrap_err();
            assert!(error.contains("floyd-steinberg"), "{error}");
        }
    }

    #[test]
    fn rotations_are_quarter_turns() {
        for degrees in [0, 90, 180, 270] {
            let rotation = Rotation::from_degrees(degrees).unwrap();
            assert_eq!(rotation.degrees(), degrees);
        }
        assert_eq!(Rotation::from_degrees(45), None);
        assert_eq!(Rotation::from_degrees(360), None);
    }

    #[test]
    fn defaults_follow_the_paper() {
        assert_eq!(ImageOptions::default(), ImageOptions::for_dots(576));
        assert_eq!(ImageOptions::for_paper(58).max_width, 384);
        assert_eq!(ImageOptions::default().dither, Dither::Threshold(128));
    }
}
