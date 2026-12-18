//! Conversion of image files into ESC/POS raster data.
//!
//! The image is scaled down to the printable width, composited onto white
//! paper (so transparent backgrounds print as nothing rather than black),
//! thresholded and sent as consecutive `GS v 0` bands with
//! [`EscPos::raster_image`], whose headers always describe exactly the data
//! that follows them.

use std::path::Path;

use image::{DynamicImage, ImageReader, Limits};
use rongta_escpos::{EscPos, RASTER_MAX_WIDTH_BYTES};

/// Largest image (in pixels per side) that is decoded at all.
pub const MAX_SOURCE_DIMENSION: u32 = 16_384;
/// Memory the decoder may allocate.
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;
/// Tallest logo printed, in dots after scaling (about 1 m of paper at
/// 203 dpi). Taller images are rejected instead of wasting a roll.
pub const MAX_LOGO_ROWS: u32 = 8_000;

/// Printable width in dots for a paper width in millimetres.
pub fn max_width_dots(paper_width_mm: u32) -> u32 {
    match paper_width_mm {
        58 => 384,
        76 => 512,
        _ => 576,
    }
}

/// Decode an image file with bounded dimensions and memory.
pub fn load(path: &str) -> Result<DynamicImage, String> {
    if path.trim().is_empty() {
        return Err("Choose an image file first".into());
    }
    let shown = Path::new(path).display();
    let mut reader = ImageReader::open(path)
        .map_err(|e| format!("cannot read {shown}: {e}"))?
        .with_guessed_format()
        .map_err(|e| format!("cannot read {shown}: {e}"))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| format!("cannot decode {shown}: {e}"))
}

/// Luminance of a pixel composited onto white paper.
fn paper_luma(r: u8, g: u8, b: u8, a: u8) -> u8 {
    // ITU-R BT.601 weights; at most 255 * 1000 / 1000.
    let luma = (299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b)) / 1000;
    let a = u32::from(a);
    let composited = (luma * a + 255 * (255 - a) + 127) / 255;
    // Bounded by 255 by construction.
    u8::try_from(composited).unwrap_or(u8::MAX)
}

/// Convert an image to 1-bit raster rows (MSB first, 1 = black dot).
///
/// Returns `(width_bytes, data)`, where `data.len()` is a multiple of
/// `width_bytes`. Images wider than `max_width` dots are scaled down,
/// keeping the aspect ratio; images taller than [`MAX_LOGO_ROWS`] after
/// scaling are rejected.
pub fn raster(img: &DynamicImage, max_width: u32) -> Result<(u16, Vec<u8>), String> {
    if img.width() == 0 || img.height() == 0 {
        return Err("the image is empty".into());
    }
    let max_width = max_width.clamp(8, u32::from(RASTER_MAX_WIDTH_BYTES) * 8);
    let scaled;
    let img = if img.width() > max_width {
        scaled = img.resize(max_width, u32::MAX, image::imageops::FilterType::Triangle);
        &scaled
    } else {
        img
    };
    let rgba = img.to_rgba8();
    let (width, height) = rgba.dimensions();
    if height == 0 {
        return Err("the image is empty after scaling".into());
    }
    if height > MAX_LOGO_ROWS {
        return Err(format!(
            "the image is {height} dots tall at the printable width; the maximum is {MAX_LOGO_ROWS}"
        ));
    }
    let width_bytes = u16::try_from(width.div_ceil(8))
        .ok()
        .filter(|w| *w <= RASTER_MAX_WIDTH_BYTES)
        .ok_or_else(|| format!("the image is {width} dots wide, too wide for the printer"))?;
    let row_len = usize::from(width_bytes);
    let mut data = vec![0u8; row_len * height as usize];
    for (x, y, pixel) in rgba.enumerate_pixels() {
        let [r, g, b, a] = pixel.0;
        if paper_luma(r, g, b, a) < 128 {
            let index = y as usize * row_len + (x / 8) as usize;
            data[index] |= 0x80 >> (x % 8);
        }
    }
    Ok((width_bytes, data))
}

/// ESC/POS bytes that print `img` centred, followed by a short feed.
pub fn escpos(img: &DynamicImage, paper_width_mm: u32) -> Result<Vec<u8>, String> {
    let (width_bytes, data) = raster(img, max_width_dots(paper_width_mm))?;
    let mut esc = EscPos::new();
    esc.init().align(rongta_escpos::Align::Center);
    esc.raster_image(width_bytes, &data)
        .map_err(|e| format!("cannot encode the image: {e}"))?;
    esc.align(rongta_escpos::Align::Left).feed(3);
    Ok(esc.into_bytes())
}

/// Load an image file and convert it with [`escpos`].
pub fn escpos_from_file(path: &str, paper_width_mm: u32) -> Result<Vec<u8>, String> {
    escpos(&load(path)?, paper_width_mm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Luma, Rgba, RgbaImage};
    use rongta_escpos::{GS, RASTER_BAND_ROWS};

    /// Offsets of `GS v 0` headers and the (width, height) they announce,
    /// walking the stream band by band (so pixel data is never misread as
    /// a header).
    fn raster_bands(bytes: &[u8]) -> Vec<(u16, u16)> {
        let start = bytes
            .windows(3)
            .position(|w| w == [GS, b'v', b'0'])
            .expect("raster header");
        let mut at = start;
        let mut bands = Vec::new();
        while bytes.get(at..at + 3) == Some(&[GS, b'v', b'0'][..]) {
            let w = u16::from_le_bytes([bytes[at + 4], bytes[at + 5]]);
            let h = u16::from_le_bytes([bytes[at + 6], bytes[at + 7]]);
            bands.push((w, h));
            at += 8 + usize::from(w) * usize::from(h);
        }
        bands
    }

    #[test]
    fn transparent_background_prints_white() {
        // Transparent black background with one opaque black pixel.
        let mut img = RgbaImage::from_pixel(16, 2, Rgba([0, 0, 0, 0]));
        img.put_pixel(3, 1, Rgba([0, 0, 0, 255]));
        let (width_bytes, data) = raster(&DynamicImage::ImageRgba8(img), 576).unwrap();
        assert_eq!(width_bytes, 2);
        assert_eq!(data, vec![0, 0, 0x10, 0]);
    }

    #[test]
    fn half_transparent_dark_pixel_is_light() {
        assert!(paper_luma(0, 0, 0, 255) < 128);
        assert!(paper_luma(0, 0, 0, 0) >= 128);
        assert!(paper_luma(0, 0, 0, 100) >= 128);
        assert_eq!(paper_luma(255, 255, 255, 255), 255);
    }

    #[test]
    fn wide_images_are_scaled_to_the_paper() {
        let img = DynamicImage::ImageLuma8(GrayImage::from_pixel(1000, 10, Luma([0])));
        let (width_bytes, data) = raster(&img, max_width_dots(58)).unwrap();
        assert_eq!(width_bytes, 48);
        assert_eq!(data.len() % 48, 0);
        assert!(data.iter().all(|b| *b == 0xFF));
    }

    #[test]
    fn tall_images_are_banded_with_exact_headers() {
        let rows = u32::from(RASTER_BAND_ROWS) * 2 + 5;
        let img = DynamicImage::ImageLuma8(GrayImage::from_pixel(64, rows, Luma([255])));
        let bytes = escpos(&img, 80).unwrap();
        let bands = raster_bands(&bytes);
        assert_eq!(
            bands,
            vec![(8, RASTER_BAND_ROWS), (8, RASTER_BAND_ROWS), (8, 5)]
        );
        let total: u32 = bands.iter().map(|(_, h)| u32::from(*h)).sum();
        assert_eq!(total, rows);
    }

    #[test]
    fn too_tall_images_are_rejected() {
        let img = DynamicImage::ImageLuma8(GrayImage::new(8, MAX_LOGO_ROWS + 1));
        assert!(raster(&img, 576).is_err());
        // A tall image that fits after scaling down is fine.
        let img = DynamicImage::ImageLuma8(GrayImage::new(1152, MAX_LOGO_ROWS + 1));
        let (width_bytes, data) = raster(&img, 576).unwrap();
        assert_eq!(width_bytes, 72);
        assert!(data.len() / 72 <= MAX_LOGO_ROWS as usize);
    }

    #[test]
    fn odd_widths_pad_the_last_byte() {
        let img = DynamicImage::ImageLuma8(GrayImage::from_pixel(10, 1, Luma([0])));
        let (width_bytes, data) = raster(&img, 576).unwrap();
        assert_eq!(width_bytes, 2);
        assert_eq!(data, vec![0xFF, 0xC0]);
    }

    #[test]
    fn empty_path_is_rejected() {
        assert!(escpos_from_file("", 80).is_err());
        assert!(escpos_from_file("/nonexistent/logo.png", 80).is_err());
    }
}
