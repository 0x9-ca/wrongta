//! Finished dots: checks, preview and printing.

use std::fmt;
use std::io::Cursor;

use image::{GrayImage, ImageFormat, Luma};
use rongta_escpos::{Align, Bitmap, EscPos, GS};

use crate::logo::DEFAULT_WIDTH_DOTS;

/// An image as black and white dots, exactly as the printer gets it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raster {
    width: u32,
    height: u32,
    rows: Vec<u8>,
}

impl Raster {
    /// `rows` must hold `height` rows of `width` dots, each row in whole
    /// bytes, high bit first, 1 = black and unused bits 0.
    pub(crate) fn new(width: u32, height: u32, rows: Vec<u8>) -> Self {
        debug_assert_eq!(rows.len(), (width.div_ceil(8) * height) as usize);
        Self {
            width,
            height,
            rows,
        }
    }

    /// Dots from another source, such as a stored logo or a rendered
    /// receipt: whole rows of `width_bytes` bytes, high bit first, 1 = black.
    pub fn from_rows(width_bytes: u16, rows: Vec<u8>) -> Result<Self, String> {
        let stride = usize::from(width_bytes);
        if rows.is_empty() || stride == 0 {
            return Err("the image is empty".into());
        }
        if !rows.len().is_multiple_of(stride) {
            return Err("the last row of the image is incomplete".into());
        }
        let height = u32::try_from(rows.len() / stride).map_err(|_| "the image is too tall")?;
        Ok(Self {
            width: u32::from(width_bytes) * 8,
            height,
            rows,
        })
    }

    /// Width in dots.
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Height in dots. At 203 dpi, 8 rows are 1 mm of paper.
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Length of a row in bytes.
    pub fn width_bytes(&self) -> u16 {
        // At most RASTER_MAX_WIDTH_BYTES or the argument of from_rows.
        self.width.div_ceil(8) as u16
    }

    /// The rows from top to bottom, high bit first, 1 = black.
    pub fn rows(&self) -> &[u8] {
        &self.rows
    }

    pub fn into_rows(self) -> Vec<u8> {
        self.rows
    }

    /// The dots as a picture for a receipt template.
    pub fn into_bitmap(self) -> Result<Bitmap, String> {
        let width = u16::try_from(self.width).map_err(|_| "the image is too wide")?;
        Bitmap::new(width, self.rows).map_err(|e| e.to_string())
    }

    /// Whether the dot at a position is black.
    fn is_black(&self, x: u32, y: u32) -> bool {
        let index = y as usize * usize::from(self.width_bytes()) + x as usize / 8;
        self.rows[index] & (0x80 >> (x % 8)) != 0
    }

    /// Number of black dots.
    pub fn black_dots(&self) -> u64 {
        self.rows
            .iter()
            .map(|byte| u64::from(byte.count_ones()))
            .sum()
    }

    /// Set if the result is most likely not what the user wants.
    pub fn warning(&self) -> Option<RasterWarning> {
        let black = self.black_dots();
        let all = u64::from(self.width) * u64::from(self.height);
        if black == 0 {
            Some(RasterWarning::Blank)
        } else if black * 100 >= all * MOSTLY_BLACK_PERCENT {
            Some(RasterWarning::MostlyBlack)
        } else {
            None
        }
    }

    /// The dots as a grey image with nothing but black and white.
    pub fn to_image(&self) -> GrayImage {
        GrayImage::from_fn(self.width, self.height, |x, y| {
            Luma([if self.is_black(x, y) { 0 } else { 255 }])
        })
    }

    /// The dots as a PNG file, for a preview.
    pub fn to_png(&self) -> Result<Vec<u8>, String> {
        let mut file = Cursor::new(Vec::new());
        self.to_image()
            .write_to(&mut file, ImageFormat::Png)
            .map_err(|e| format!("cannot encode the preview: {e}"))?;
        Ok(file.into_inner())
    }

    /// ESC/POS bytes that print the dots, followed by a short feed.
    ///
    /// `paper_dots` is the printable width of the paper. It decides where a
    /// centred or right-aligned image goes. The bytes start with `ESC @`, so
    /// the modes of an earlier program do not matter.
    pub fn to_escpos(&self, align: Align, paper_dots: u32) -> Result<Vec<u8>, String> {
        if self.width > paper_dots {
            return Err(format!(
                "the image is {} dots wide, and the paper has room for {paper_dots}",
                self.width
            ));
        }
        let mut esc = EscPos::new();
        esc.init();
        if paper_dots != DEFAULT_WIDTH_DOTS {
            // ESC @ also restores the printer's own print width. An image for
            // narrower paper would be aligned on that width and run over the
            // edge. The Windows driver sends the same command for each paper
            // size. Not tested on the RP332 with narrow paper.
            let [low, high] = u16::try_from(paper_dots)
                .map_err(|_| format!("a print width of {paper_dots} dots is not possible"))?
                .to_le_bytes();
            esc.raw(&[GS, b'W', low, high]);
        }
        esc.align(align);
        esc.raster_image(self.width_bytes(), &self.rows)
            .map_err(|e| format!("cannot encode the image: {e}"))?;
        esc.align(Align::Left).feed(3);
        Ok(esc.into_bytes())
    }
}

/// From this share of black dots on, [`RasterWarning::MostlyBlack`] applies.
const MOSTLY_BLACK_PERCENT: u64 = 90;

/// A result that is most likely a mistake. The text says what to change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterWarning {
    /// There is no black dot. A light logo is the usual cause.
    Blank,
    /// At least 90 % of the dots are black. A dark photo without dithering or
    /// a logo on a dark background is the usual cause.
    MostlyBlack,
}

impl fmt::Display for RasterWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blank => {
                "The image has no dark areas, so the paper would stay blank. Use a darker image, \
                 a higher threshold or dithering, or invert it."
            }
            Self::MostlyBlack => {
                "The image is almost completely black on paper. Use a lighter image, a lower \
                 threshold or dithering, or invert it."
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rongta_escpos::RASTER_MAX_WIDTH_BYTES;

    #[test]
    fn previews_show_every_dot() {
        let raster = Raster::new(10, 2, vec![0x80, 0x40, 0x01, 0x80]);
        assert_eq!((raster.width_bytes(), raster.black_dots()), (2, 4));
        let img = image::load_from_memory(&raster.to_png().unwrap())
            .unwrap()
            .to_luma8();
        assert_eq!(img.dimensions(), (10, 2));
        let black: Vec<_> = img
            .enumerate_pixels()
            .filter(|(_, _, shade)| shade.0[0] == 0)
            .map(|(x, y, _)| (x, y))
            .collect();
        assert_eq!(black, [(0, 0), (9, 0), (7, 1), (8, 1)]);
        assert!(img.pixels().all(|shade| matches!(shade.0[0], 0 | 255)));
    }

    #[test]
    fn rows_from_elsewhere_are_checked() {
        let raster = Raster::from_rows(2, vec![0xFF; 6]).unwrap();
        assert_eq!((raster.width(), raster.height()), (16, 3));
        assert_eq!(raster.into_rows(), [0xFF; 6]);
        assert!(Raster::from_rows(2, vec![0; 5]).is_err());
        assert!(Raster::from_rows(2, vec![]).is_err());
        assert!(Raster::from_rows(0, vec![0]).is_err());
    }

    #[test]
    fn blank_and_nearly_black_results_are_reported() {
        // 100 dots in rows of 10, padded to two bytes.
        let with_black = |count: u32| {
            let img = GrayImage::from_fn(10, 10, |x, y| {
                Luma([if y * 10 + x < count { 0 } else { 255 }])
            });
            let rows = crate::dither::to_rows(&img, Default::default());
            Raster::new(10, 10, rows).warning()
        };
        assert_eq!(with_black(0), Some(RasterWarning::Blank));
        assert_eq!(with_black(1), None);
        assert_eq!(with_black(89), None);
        assert_eq!(with_black(90), Some(RasterWarning::MostlyBlack));
        assert_eq!(with_black(100), Some(RasterWarning::MostlyBlack));
    }

    #[test]
    fn printing_keeps_the_image_on_the_paper() {
        let raster = Raster::new(8, 1, vec![0xFF]);
        let bytes = raster.to_escpos(Align::Right, 512).unwrap();
        assert_eq!(
            bytes[..9],
            [0x1B, b'@', 0x1D, b'W', 0x00, 0x02, 0x1B, b'a', 2]
        );
        assert!(raster.to_escpos(Align::Left, 7).is_err());
        assert!(raster.to_escpos(Align::Left, 70_000).is_err());
        let wide = Raster::from_rows(RASTER_MAX_WIDTH_BYTES + 1, vec![0; 129]).unwrap();
        assert!(wide.to_escpos(Align::Left, 2000).is_err());
    }
}
