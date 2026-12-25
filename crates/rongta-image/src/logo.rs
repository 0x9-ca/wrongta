//! Conversion of image files into dots and ESC/POS raster data.
//!
//! [`load`] decodes a file and [`convert`] turns the image into a [`Raster`]
//! as [`ImageOptions`] say. By default the image is composited onto white
//! paper (so transparent backgrounds print as nothing rather than black),
//! scaled down to the printable width and thresholded.
//!
//! Decoding a photo takes far longer than converting it, so a preview should
//! keep the loaded image while the user changes the options.
//!
//! [`escpos`] and [`escpos_from_file`] are the short way with the defaults.
//! Images are sent as consecutive `GS v 0` bands with
//! [`EscPos::raster_image`](rongta_escpos::EscPos::raster_image), whose
//! headers always describe exactly the data that follows them.

use std::borrow::Cow;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use image::error::LimitErrorKind;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{
    DynamicImage, GrayImage, ImageBuffer, ImageDecoder, ImageError, ImageFormat, ImageReader,
    Limits, Luma, LumaA, Pixel,
};
use rongta_escpos::{Align, RASTER_MAX_WIDTH_BYTES};

use crate::dither;
use crate::options::{Fit, ImageOptions, Rotation};
use crate::raster::{Raster, RasterWarning};

/// The image formats that [`load`] reads, for messages and hints.
pub const SUPPORTED_FORMATS: &str = "PNG, JPEG or BMP";
/// Largest image (in pixels per side) that is decoded at all.
pub const MAX_SOURCE_DIMENSION: u32 = 16_384;
/// Most pixels that are decoded, enough for the photos of a 64 megapixel
/// camera. A progressive JPEG needs the most memory while it is decoded: 9
/// bytes for each pixel, so 576 MiB at this limit, or 11 bytes and 704 MiB
/// with the four colours of a printing press (CMYK).
pub const MAX_SOURCE_PIXELS: u64 = 64 * 1024 * 1024;
/// Largest JPEG file. The decoder reads the whole file into memory before it
/// looks at the contents.
const MAX_JPEG_FILE: u64 = 64 * 1024 * 1024;
/// Memory for the decoded pixels. The working memory of the JPEG decoder is
/// not part of it and is only bounded by [`MAX_SOURCE_PIXELS`].
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;
/// Tallest logo printed, in dots after scaling (about 1 m of paper at
/// 203 dpi). Taller images are rejected instead of wasting a roll.
pub const MAX_LOGO_ROWS: u32 = 8_000;
/// Printable width of 80 mm paper, which the RP332 uses after `ESC @`.
pub(crate) const DEFAULT_WIDTH_DOTS: u32 = 576;

/// Printable width in dots for a paper width in millimetres.
pub fn max_width_dots(paper_width_mm: u32) -> u32 {
    match paper_width_mm {
        58 => 384,
        76 => 512,
        _ => DEFAULT_WIDTH_DOTS,
    }
}

/// Decode an image file with bounded dimensions and memory.
///
/// The result is upright (cameras store the orientation beside the pixels)
/// and holds grey shades, with an alpha channel if the file has one. The
/// conversion to dots needs no more than that, and it takes a fraction of
/// the memory.
pub fn load(path: &str) -> Result<DynamicImage, String> {
    if path.trim().is_empty() {
        return Err("Choose an image file first".into());
    }
    decode_file(Path::new(path))
        .map_err(|e| format!("cannot open {} as an image: {e}", Path::new(path).display()))
}

/// [`load`] without the path in its messages.
pub(crate) fn decode_file(path: &Path) -> Result<DynamicImage, String> {
    // Before opening it: a pipe or a serial port can block for ever.
    if !path.metadata().map_err(|e| e.to_string())?.is_file() {
        return Err("it is not a regular file".into());
    }
    let file = File::open(path).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    if !is_on_disk(&file) {
        return Err("it is not a regular file".into());
    }
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    // The contents decide, not the extension.
    let mut reader = ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    match reader.format() {
        Some(ImageFormat::Png | ImageFormat::Bmp) => {}
        Some(ImageFormat::Jpeg) if len <= MAX_JPEG_FILE => {}
        Some(ImageFormat::Jpeg) => {
            return Err(format!(
                "the file has {len} bytes, and at most {MAX_JPEG_FILE} are read"
            ))
        }
        _ => return Err(format!("it is not a {SUPPORTED_FORMATS} file")),
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_DIMENSION);
    limits.max_image_height = Some(MAX_SOURCE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    // Images with 16 bits per sample reach the memory limit first.
    let pixel_bytes = u64::from(decoder.color_type().bytes_per_pixel());
    let max_pixels = MAX_SOURCE_PIXELS.min(MAX_DECODE_ALLOC / pixel_bytes);
    if u64::from(width) * u64::from(height) > max_pixels {
        return Err(too_large(max_pixels));
    }
    // Damaged metadata is no reason to refuse the picture.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    // The same steps as in ImageReader::decode, which ignores the orientation.
    limits
        .reserve(decoder.total_bytes())
        .map_err(decode_error)?;
    decoder.set_limits(limits).map_err(decode_error)?;
    let mut img = to_shades(DynamicImage::from_decoder(decoder).map_err(decode_error)?);
    img.apply_orientation(orientation);
    Ok(img)
}

/// Whether an open file is on a disk or a network share. The metadata that
/// Windows returns for a pipe are not specified and could pass for a file's.
#[cfg(windows)]
fn is_on_disk(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};
    // SAFETY: the file owns a live handle, and the call only reads its type.
    unsafe { GetFileType(file.as_raw_handle()) == FILE_TYPE_DISK }
}

fn too_large(max_pixels: u64) -> String {
    format!(
        "it is too large; reduce it to at most {MAX_SOURCE_DIMENSION} pixels per side and {} \
         million pixels in all",
        max_pixels / 1_000_000
    )
}

fn decode_error(e: ImageError) -> String {
    match e {
        ImageError::Limits(e) if e.kind() == LimitErrorKind::DimensionError => {
            too_large(MAX_SOURCE_PIXELS)
        }
        e => e.to_string(),
    }
}

/// The two sample sizes of decoded images. Images with 16 bits per sample
/// keep them until they are scaled, so that rounding happens only once.
trait Sample: Copy + Into<u64> + TryFrom<u64> {
    const WHITE: Self;
    fn inverted(self) -> Self;
    /// Red, green, blue and alpha of every pixel.
    fn rgba(img: DynamicImage) -> Vec<Self>;
}

impl Sample for u8 {
    const WHITE: u8 = u8::MAX;
    fn inverted(self) -> u8 {
        !self
    }
    fn rgba(img: DynamicImage) -> Vec<u8> {
        img.into_rgba8().into_raw()
    }
}

impl Sample for u16 {
    const WHITE: u16 = u16::MAX;
    fn inverted(self) -> u16 {
        !self
    }
    fn rgba(img: DynamicImage) -> Vec<u16> {
        img.into_rgba16().into_raw()
    }
}

/// Collect what `f` appends for each pixel, from left to right and from top
/// to bottom. Only a few rows are held as RGBA at a time.
fn map_pixels<S: Sample>(img: &DynamicImage, mut f: impl FnMut([S; 4], &mut Vec<S>)) -> Vec<S> {
    const ROWS: u32 = 64;
    let mut out = Vec::new();
    for y in (0..img.height()).step_by(ROWS as usize) {
        let rows = S::rgba(img.crop_imm(0, y, img.width(), ROWS));
        for pixel in rows.as_chunks().0 {
            f(*pixel, &mut out);
        }
    }
    out
}

/// Luminance of a colour with the ITU-R BT.601 weights.
fn luma<S: Sample>(r: S, g: S, b: S) -> S {
    let sum = 299 * r.into() + 587 * g.into() + 114 * b.into();
    // At most the largest sample, because the weights add up to 1000.
    S::try_from(sum / 1000).unwrap_or(S::WHITE)
}

/// Shade of a pixel composited onto white paper.
fn on_white<S: Sample>(shade: S, alpha: S) -> S {
    let white: u64 = S::WHITE.into();
    let alpha: u64 = alpha.into();
    let sum = shade.into() * alpha + white * (white - alpha);
    // At most white: this is a weighted mean of the shade and white.
    S::try_from((sum + white / 2) / white).unwrap_or(S::WHITE)
}

/// `pixels` as an image of the size of `like`.
fn image_like<P>(like: &DynamicImage, pixels: Vec<P::Subpixel>) -> DynamicImage
where
    P: Pixel,
    DynamicImage: From<ImageBuffer<P, Vec<P::Subpixel>>>,
{
    ImageBuffer::<P, _>::from_raw(like.width(), like.height(), pixels)
        .expect("map_pixels returns the samples of every pixel")
        .into()
}

/// Reduce an image to grey shades, and keep the alpha channel if it has one.
fn to_shades(img: DynamicImage) -> DynamicImage {
    fn opaque<S: Sample>(img: &DynamicImage) -> Vec<S> {
        map_pixels(img, |[r, g, b, _], out| out.push(luma(r, g, b)))
    }
    fn with_alpha<S: Sample>(img: &DynamicImage) -> Vec<S> {
        map_pixels(img, |[r, g, b, a], out| out.extend([luma(r, g, b), a]))
    }
    match &img {
        DynamicImage::ImageLuma8(_)
        | DynamicImage::ImageLumaA8(_)
        | DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA16(_) => img,
        DynamicImage::ImageRgb16(_) => image_like::<Luma<u16>>(&img, opaque(&img)),
        DynamicImage::ImageRgba16(_) => image_like::<LumaA<u16>>(&img, with_alpha(&img)),
        _ if img.color().has_alpha() => image_like::<LumaA<u8>>(&img, with_alpha(&img)),
        _ => image_like::<Luma<u8>>(&img, opaque(&img)),
    }
}

/// The image as grey shades on white paper, without an alpha channel.
///
/// `invert` changes the image and not the paper, so transparent areas stay
/// white.
///
/// This comes before scaling. A scaled image mixes the hidden colour of
/// transparent pixels into the visible ones, and when that is white, thin
/// dark lines beside them fade away.
fn on_paper(img: &DynamicImage, invert: bool) -> Cow<'_, DynamicImage> {
    let shades8 = || shades::<u8>(img, invert);
    let shades16 = || shades::<u16>(img, invert);
    match img {
        DynamicImage::ImageLuma8(_) | DynamicImage::ImageLuma16(_) if !invert => Cow::Borrowed(img),
        DynamicImage::ImageLuma16(_)
        | DynamicImage::ImageLumaA16(_)
        | DynamicImage::ImageRgb16(_)
        | DynamicImage::ImageRgba16(_) => Cow::Owned(image_like::<Luma<u16>>(img, shades16())),
        _ => Cow::Owned(image_like::<Luma<u8>>(img, shades8())),
    }
}

/// Shades of the pixels on white paper.
fn shades<S: Sample>(img: &DynamicImage, invert: bool) -> Vec<S> {
    map_pixels(img, |[r, g, b, a], out| {
        let shade: S = luma(r, g, b);
        let shade = if invert { shade.inverted() } else { shade };
        out.push(on_white(shade, a));
    })
}

/// `img` without the white margins, or all of it if there is nothing else.
fn trimmed(img: Cow<'_, DynamicImage>) -> Cow<'_, DynamicImage> {
    /// Shades from here on count as white. JPEG files rarely have margins
    /// that are exactly white.
    const NEARLY_WHITE: u8 = 248;
    let shades = match &*img {
        DynamicImage::ImageLuma8(shades) => Cow::Borrowed(shades),
        other => Cow::Owned(other.to_luma8()),
    };
    // Left, top, right and bottom edge of the picture.
    let mut edges: Option<[u32; 4]> = None;
    for (x, y, Luma([shade])) in shades.enumerate_pixels() {
        if *shade < NEARLY_WHITE {
            let [left, top, right, bottom] = edges.unwrap_or([x, y, x, y]);
            edges = Some([left.min(x), top, right.max(x), bottom.max(y)]);
        }
    }
    match edges {
        Some([left, top, right, bottom])
            if (right - left + 1, bottom - top + 1) != shades.dimensions() =>
        {
            Cow::Owned(img.crop_imm(left, top, right - left + 1, bottom - top + 1))
        }
        _ => img,
    }
}

/// Size in dots of an image of `width` x `height` pixels.
fn target_size(width: u32, height: u32, options: &ImageOptions) -> Result<(u32, u32), String> {
    let max_width = options
        .max_width
        .clamp(8, u32::from(RASTER_MAX_WIDTH_BYTES) * 8);
    let target = match options.fit {
        Fit::Shrink => width.min(max_width),
        Fit::Fill => max_width,
        Fit::Width(dots) => dots.clamp(1, max_width),
        Fit::Exact if width <= max_width => width,
        Fit::Exact => {
            return Err(format!(
                "the image is {width} dots wide, and the paper has room for {max_width}"
            ))
        }
    };
    // The same rounding as in DynamicImage::resize.
    let ratio = f64::from(target) / f64::from(width);
    let rows = ((f64::from(height) * ratio).round() as u32).max(1);
    // Before the image is scaled, because that takes memory for each row.
    if rows > MAX_LOGO_ROWS {
        return Err(format!(
            "the image is {rows} dots tall at the printable width; the maximum is {MAX_LOGO_ROWS}"
        ));
    }
    Ok((target, rows))
}

/// Apply [`ImageOptions::brightness`] and [`ImageOptions::contrast`].
fn adjust(shades: &mut GrayImage, brightness: i32, contrast: i32) {
    if (brightness, contrast) == (0, 0) {
        return;
    }
    let brightness = f64::from(brightness.clamp(-100, 100));
    let contrast = f64::from(contrast.clamp(-100, 100));
    let table: Vec<u8> = (0..=255u8)
        .map(|shade| {
            // A gamma curve from 4 to 1/4. Adding a constant instead would
            // turn the paper grey or make black areas pale.
            let mut value = (f64::from(shade) / 255.0).powf((-brightness / 50.0).exp2());
            if contrast >= 100.0 {
                value = if value < 0.5 { 0.0 } else { 1.0 };
            } else if contrast > 0.0 {
                value = 0.5 + (value - 0.5) * 100.0 / (100.0 - contrast);
            } else {
                value = 1.0 - (1.0 - value) * (100.0 + contrast) / 100.0;
            }
            // The cast limits the value to 0 to 255.
            (value * 255.0).round() as u8
        })
        .collect();
    for Luma([shade]) in shades.pixels_mut() {
        *shade = table[usize::from(*shade)];
    }
}

/// Convert an image to dots.
///
/// The proportions are kept. An image that is taller than [`MAX_LOGO_ROWS`]
/// after scaling is an error. Look at [`Raster::warning`] before printing: a
/// light image can give blank paper.
pub fn convert(img: &DynamicImage, options: &ImageOptions) -> Result<Raster, String> {
    if img.width() == 0 || img.height() == 0 {
        return Err("the image is empty".into());
    }
    let mut paper = on_paper(img, options.invert);
    if options.trim {
        paper = trimmed(paper);
    }
    paper = match options.rotate {
        Rotation::None => paper,
        Rotation::Quarter => Cow::Owned(paper.rotate90()),
        Rotation::Half => Cow::Owned(paper.rotate180()),
        Rotation::ThreeQuarters => Cow::Owned(paper.rotate270()),
    };
    let (width, height) = target_size(paper.width(), paper.height(), options)?;
    let mut shades = if (width, height) == (paper.width(), paper.height()) {
        paper.into_owned().into_luma8()
    } else {
        paper
            .resize_exact(width, height, FilterType::Triangle)
            .into_luma8()
    };
    adjust(&mut shades, options.brightness, options.contrast);
    let rows = dither::to_rows(&shades, options.dither);
    Ok(Raster::new(width, height, rows))
}

/// Convert an image to 1-bit raster rows (MSB first, 1 = black dot) with the
/// default options.
///
/// Returns `(width_bytes, data)`, where `data.len()` is a multiple of
/// `width_bytes`. Images wider than `max_width` dots are scaled down,
/// keeping the aspect ratio; images taller than [`MAX_LOGO_ROWS`] after
/// scaling are rejected.
pub fn raster(img: &DynamicImage, max_width: u32) -> Result<(u16, Vec<u8>), String> {
    let raster = convert(img, &ImageOptions::for_dots(max_width))?;
    Ok((raster.width_bytes(), raster.into_rows()))
}

/// ESC/POS bytes that print `img` centred, followed by a short feed.
///
/// An image without any dark area is an error. It would only feed blank
/// paper, and that looks like a fault of the printer.
pub fn escpos(img: &DynamicImage, paper_width_mm: u32) -> Result<Vec<u8>, String> {
    let options = ImageOptions::for_paper(paper_width_mm);
    let raster = convert(img, &options)?;
    if raster.warning() == Some(RasterWarning::Blank) {
        return Err(
            "the image has no dark areas, so the paper would stay blank; use a darker image".into(),
        );
    }
    raster.to_escpos(Align::Center, options.max_width)
}

/// Load an image file and convert it with [`escpos`].
pub fn escpos_from_file(path: &str, paper_width_mm: u32) -> Result<Vec<u8>, String> {
    escpos(&load(path)?, paper_width_mm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options::Dither;
    use crate::test_dir::TestDir;
    use image::codecs::jpeg::JpegEncoder;
    use image::{ImageEncoder, RgbImage, Rgba, RgbaImage};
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
        assert!(on_white(0u8, 255) < 128);
        assert!(on_white(0u8, 0) >= 128);
        assert!(on_white(0u8, 100) >= 128);
        assert_eq!(on_white(255u8, 255), 255);
        assert_eq!(on_white(u16::MAX, 0), u16::MAX);
        assert_eq!(on_white(0u16, u16::MAX), 0);
        assert_eq!(luma(255u8, 255, 255), 255);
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
        let img = DynamicImage::ImageLuma8(GrayImage::from_pixel(64, rows, Luma([0])));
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

    #[test]
    fn hidden_colours_do_not_fade_thin_lines() {
        // Lines of 3 dots every 8, scaled down to a quarter.
        let on = |background: [u8; 4]| {
            let img = RgbaImage::from_fn(2304, 16, |x, _| {
                Rgba(if x % 8 < 3 {
                    [0, 0, 0, 255]
                } else {
                    background
                })
            });
            raster(&img.into(), 576).unwrap()
        };
        let opaque = on([255, 255, 255, 255]);
        assert!(opaque.1.iter().any(|byte| *byte != 0));
        assert!(on([255, 255, 255, 0]) == opaque);
        assert!(on([0, 0, 0, 0]) == opaque);
    }

    #[test]
    fn an_image_that_would_print_blank_is_refused() {
        for colour in [
            [255, 255, 255, 255],
            [255, 200, 60, 255],
            [247, 147, 26, 255],
            [0; 4],
        ] {
            let img = DynamicImage::from(RgbaImage::from_pixel(64, 8, Rgba(colour)));
            let error = escpos(&img, 80).unwrap_err();
            assert!(error.contains("no dark areas"), "{error}");
            // The logo list accepts it, because a blank logo can be intended.
            assert!(raster(&img, 576).is_ok());
        }
    }

    #[test]
    fn narrow_paper_sets_the_print_width_before_centring() {
        let img = DynamicImage::ImageLuma8(GrayImage::from_pixel(8, 1, Luma([0])));
        let raster = [0x1D, b'v', b'0', 0, 1, 0, 1, 0, 0xFF];
        for (paper, start) in [
            // The bytes for 80 mm paper are those of version 0.4.0.
            (80, &[0x1B, b'@', 0x1B, b'a', 1][..]),
            (76, &[0x1B, b'@', 0x1D, b'W', 0x00, 0x02, 0x1B, b'a', 1]),
            (58, &[0x1B, b'@', 0x1D, b'W', 0x80, 0x01, 0x1B, b'a', 1]),
        ] {
            let bytes = escpos(&img, paper).unwrap();
            assert_eq!(bytes[..start.len()], *start);
            assert_eq!(bytes[start.len()..][..raster.len()], raster);
        }
    }

    #[test]
    fn deep_images_convert_like_ordinary_ones() {
        let img = RgbaImage::from_fn(600, 16, |x, y| {
            let shade = if (x / 7 + y / 3) % 2 == 0 { 0 } else { 255 };
            Rgba([shade, shade, shade, if x % 5 == 0 { 0 } else { 255 }])
        });
        let img = DynamicImage::from(img);
        let deep = DynamicImage::from(img.to_rgba16());
        for width in [576, 600] {
            assert_eq!(raster(&img, width), raster(&deep, width));
            assert_eq!(raster(&img, width), raster(&to_shades(deep.clone()), width));
        }
    }

    /// EXIF data with nothing but the orientation.
    fn exif(orientation: u8) -> Vec<u8> {
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
        exif
    }

    #[test]
    fn photos_are_turned_upright() {
        let dir = TestDir::new("exif");
        // The left half is black.
        let img = RgbImage::from_fn(32, 8, |x, _| {
            image::Rgb(if x < 16 { [0; 3] } else { [255; 3] })
        });
        // Orientation, size and the black half of the upright picture.
        for (orientation, size, black, white) in [
            (1, (32, 8), (2, 4), (29, 4)),
            (3, (32, 8), (29, 4), (2, 4)),
            (6, (8, 32), (4, 2), (4, 29)),
            (8, (8, 32), (4, 29), (4, 2)),
        ] {
            let mut file = Vec::new();
            let mut encoder = JpegEncoder::new(&mut file);
            encoder.set_exif_metadata(exif(orientation)).unwrap();
            encoder.encode_image(&img).unwrap();
            let path = dir.file("photo.jpg");
            std::fs::write(&path, file).unwrap();
            let upright = load(&path).unwrap().to_luma8();
            assert_eq!(upright.dimensions(), size, "orientation {orientation}");
            assert!(upright.get_pixel(black.0, black.1).0[0] < 50);
            assert!(upright.get_pixel(white.0, white.1).0[0] > 200);
        }
    }

    #[test]
    fn transparency_survives_loading() {
        let dir = TestDir::new("alpha");
        let path = dir.file("logo.png");
        let mut img = RgbaImage::from_pixel(16, 2, Rgba([9, 9, 9, 0]));
        img.put_pixel(3, 1, Rgba([255, 0, 0, 255]));
        img.save(&path).unwrap();
        let loaded = load(&path).unwrap();
        assert_eq!(loaded.color(), image::ColorType::La8);
        assert_eq!(raster(&loaded, 576), raster(&img.into(), 576));
    }

    #[test]
    fn the_contents_decide_about_the_format() {
        let dir = TestDir::new("formats");
        let path = dir.file("logo.jpg");
        GrayImage::new(3, 2).save(dir.file("logo.png")).unwrap();
        std::fs::rename(dir.file("logo.png"), &path).unwrap();
        assert_eq!(load(&path).unwrap().width(), 3);
        for contents in [&b"RIFF\x04\0\0\0WEBPVP8 "[..], b"GIF89a", b"<svg/>", b""] {
            let path = dir.file("other.png");
            std::fs::write(&path, contents).unwrap();
            let error = load(&path).unwrap_err();
            assert!(error.contains("other.png"), "{error}");
            assert!(error.contains(SUPPORTED_FORMATS), "{error}");
        }
    }

    /// A JPEG whose header claims a size that the data does not have.
    fn jpeg_claiming(width: u16, height: u16) -> Vec<u8> {
        let mut file = Vec::new();
        JpegEncoder::new(&mut file)
            .encode_image(&GrayImage::new(8, 8))
            .unwrap();
        let frame = file.windows(2).position(|w| w == [0xFF, 0xC0]).unwrap();
        file[frame + 5..][..2].copy_from_slice(&height.to_be_bytes());
        file[frame + 7..][..2].copy_from_slice(&width.to_be_bytes());
        file
    }

    /// A PNG with 16 bits per colour whose header claims another size.
    fn deep_png_claiming(width: u32, height: u32) -> Vec<u8> {
        let mut file = std::io::Cursor::new(Vec::new());
        DynamicImage::new_rgb16(1, 1)
            .write_to(&mut file, ImageFormat::Png)
            .unwrap();
        let mut file = file.into_inner();
        file[16..20].copy_from_slice(&width.to_be_bytes());
        file[20..24].copy_from_slice(&height.to_be_bytes());
        // CRC-32 of the header chunk.
        let crc = !file[12..29].iter().fold(!0u32, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| {
                crc >> 1 ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        });
        file[29..33].copy_from_slice(&crc.to_be_bytes());
        file
    }

    #[test]
    fn oversized_images_are_refused_before_decoding() {
        let dir = TestDir::new("limits");
        let path = dir.file("photo.jpg");
        for (width, height) in [(16_384, 16_384), (9_400, 9_400), (20_000, 8)] {
            std::fs::write(&path, jpeg_claiming(width, height)).unwrap();
            let error = load(&path).unwrap_err();
            assert!(error.contains("too large"), "{error}");
        }
        std::fs::write(&path, jpeg_claiming(8, 8)).unwrap();
        assert!(load(&path).is_ok());
        // The message names the lower limit for 16 bits per sample.
        std::fs::write(&path, deep_png_claiming(7000, 7000)).unwrap();
        let error = load(&path).unwrap_err();
        assert!(error.contains("and 44 million pixels"), "{error}");
        std::fs::write(&path, jpeg_claiming(8, 8)).unwrap();
        // A sparse file, so that nothing of this size is written.
        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(MAX_JPEG_FILE + 1).unwrap();
        let error = load(&path).unwrap_err();
        assert!(error.contains("67108865 bytes"), "{error}");
    }

    #[test]
    fn only_regular_files_are_opened() {
        let dir = TestDir::new("regular");
        assert!(load(&dir.file(""))
            .unwrap_err()
            .contains("not a regular file"));
        #[cfg(unix)]
        assert!(load("/dev/zero")
            .unwrap_err()
            .contains("not a regular file"));
    }

    /// The dots of a conversion as text, one string per row.
    fn dots(img: &DynamicImage, options: &ImageOptions) -> Vec<String> {
        let img = convert(img, options).unwrap().to_image();
        img.rows()
            .map(|row| row.map(|p| if p.0[0] == 0 { '#' } else { '.' }).collect())
            .collect()
    }

    /// An L in one shade on another, with the corner at the bottom left.
    fn letter(ink: u8, background: u8) -> DynamicImage {
        let img = GrayImage::from_fn(5, 4, |x, y| {
            let is_ink = (x == 1 && y < 3) || (y == 2 && (1..4).contains(&x));
            Luma([if is_ink { ink } else { background }])
        });
        img.into()
    }

    #[test]
    fn images_can_be_rotated_trimmed_and_inverted() {
        let defaults = ImageOptions::default();
        let img = letter(0, 255);
        assert_eq!(dots(&img, &defaults), [".#...", ".#...", ".###.", "....."]);
        let trim = ImageOptions {
            trim: true,
            ..defaults
        };
        assert_eq!(dots(&img, &trim), ["#..", "#..", "###"]);
        for (degrees, expected) in [
            (90, ["###", "#..", "#.."]),
            (180, ["###", "..#", "..#"]),
            (270, ["..#", "..#", "###"]),
        ] {
            let rotate = Rotation::from_degrees(degrees).unwrap();
            assert_eq!(dots(&img, &ImageOptions { rotate, ..trim }), expected);
        }
        let invert = ImageOptions {
            invert: true,
            ..defaults
        };
        let expected = ["#.###", "#.###", "#...#", "#####"];
        assert_eq!(dots(&img, &invert), expected);
        assert_eq!(dots(&img.to_luma16().into(), &invert), expected);
        // The margin of a light letter on black is only white when inverted.
        let light = letter(255, 0);
        assert_eq!(dots(&light, &trim).len(), 4);
        let both = ImageOptions {
            trim: true,
            ..invert
        };
        assert_eq!(dots(&light, &both), ["#..", "#..", "###"]);
        // Nothing is left to trim to.
        let blank = letter(255, 250);
        assert_eq!(dots(&blank, &trim), ["....."; 4]);
    }

    #[test]
    fn inverting_prints_a_white_logo_on_a_transparent_background() {
        let mut img = RgbaImage::from_pixel(4, 1, Rgba([0, 0, 0, 0]));
        img.put_pixel(1, 0, Rgba([255, 255, 255, 255]));
        let img = DynamicImage::from(img);
        let options = ImageOptions::default();
        let blank = convert(&img, &options).unwrap();
        assert_eq!(blank.warning(), Some(RasterWarning::Blank));
        let invert = ImageOptions {
            invert: true,
            ..options
        };
        assert_eq!(dots(&img, &invert), [".#.."]);
        assert_eq!(dots(&img.to_rgba16().into(), &invert), [".#.."]);
    }

    #[test]
    fn the_size_follows_the_fit() {
        let size = |width, height, fit| {
            let img = DynamicImage::from(GrayImage::new(width, height));
            let options = ImageOptions {
                fit,
                ..ImageOptions::for_paper(58)
            };
            convert(&img, &options).map(|raster| (raster.width(), raster.height()))
        };
        assert_eq!(size(100, 50, Fit::Shrink), Ok((100, 50)));
        assert_eq!(size(768, 50, Fit::Shrink), Ok((384, 25)));
        assert_eq!(size(100, 50, Fit::Fill), Ok((384, 192)));
        assert_eq!(size(768, 50, Fit::Fill), Ok((384, 25)));
        assert_eq!(size(100, 50, Fit::Width(50)), Ok((50, 25)));
        assert_eq!(size(100, 50, Fit::Width(200)), Ok((200, 100)));
        assert_eq!(size(100, 50, Fit::Width(5000)), Ok((384, 192)));
        assert_eq!(size(100, 1, Fit::Width(0)), Ok((1, 1)));
        assert_eq!(size(384, 50, Fit::Exact), Ok((384, 50)));
        let error = size(385, 50, Fit::Exact).unwrap_err();
        assert!(error.contains("385") && error.contains("384"), "{error}");
        // The limit counts the rows on paper, not those of the file.
        assert!(size(100, 3000, Fit::Shrink).is_ok());
        let error = size(100, 3000, Fit::Fill).unwrap_err();
        assert!(error.contains("11520"), "{error}");
        assert!(size(0, 0, Fit::Fill).is_err());
    }

    #[test]
    fn scaling_up_keeps_edges_sharp() {
        let options = ImageOptions {
            fit: Fit::Width(15),
            ..Default::default()
        };
        let enlarged = dots(&letter(0, 255), &options);
        assert_eq!(enlarged.len(), 12);
        assert_eq!(enlarged[0], "...###.........");
        assert_eq!(enlarged[7], "...#########...");
        assert_eq!(enlarged[9], "...............");
    }

    #[test]
    fn brightness_and_contrast_leave_paper_white() {
        let shade = |shade, brightness, contrast| {
            let mut img = GrayImage::from_pixel(1, 1, Luma([shade]));
            adjust(&mut img, brightness, contrast);
            img.get_pixel(0, 0).0[0]
        };
        for value in 0..=255 {
            assert_eq!(shade(value, 0, 0), value);
        }
        for brightness in [-1000, -100, -30, 0, 30, 100] {
            for contrast in [-100, -50, 0, 50, 100, 1000] {
                assert_eq!(shade(255, brightness, contrast), 255);
                if contrast >= 0 {
                    assert_eq!(shade(0, brightness, contrast), 0);
                }
            }
        }
        assert!(shade(128, 50, 0) > 160 && shade(128, -50, 0) < 90);
        assert!(shade(100, 0, 50) < 80 && shade(156, 0, 50) > 176);
        assert_eq!([shade(127, 0, 100), shade(128, 0, 100)], [0, 255]);
        assert_eq!([shade(0, 0, -50), shade(0, 0, -100)], [128, 255]);
        // Darkening makes an orange logo printable.
        let orange = RgbaImage::from_pixel(8, 1, Rgba([247, 147, 26, 255])).into();
        let darker = ImageOptions {
            brightness: -40,
            ..Default::default()
        };
        assert_eq!(dots(&orange, &ImageOptions::default()), ["........"]);
        assert_eq!(dots(&orange, &darker), ["########"]);
    }

    #[test]
    fn dithering_shows_shades_that_a_threshold_loses() {
        let img = DynamicImage::from(GrayImage::from_pixel(1152, 64, Luma([200])));
        let black = |dither| {
            let options = ImageOptions {
                dither,
                ..Default::default()
            };
            let raster = convert(&img, &options).unwrap();
            assert_eq!((raster.width(), raster.height()), (576, 32));
            raster.black_dots()
        };
        assert_eq!(black(Dither::Threshold(128)), 0);
        assert_eq!(black(Dither::Threshold(201)), 576 * 32);
        for dither in [Dither::FloydSteinberg, Dither::Atkinson, Dither::Ordered] {
            assert!((2000..5000).contains(&black(dither)), "{dither}");
        }
    }
}
