//! Shades of grey as black and white dots.
//!
//! All methods leave pure black and pure white areas alone as long as no
//! error reaches them, and work with whole numbers, so that the same image
//! gives the same dots on every PC.

use image::GrayImage;

use crate::options::Dither;

const WHITE: i32 = 255;
/// Errors are kept in sixteenths of a shade, so that little is lost when
/// they are divided.
const SCALE: i32 = 16;

/// The dots of `img` as rows of whole bytes, high bit first, 1 = black.
pub(crate) fn to_rows(img: &GrayImage, dither: Dither) -> Vec<u8> {
    match dither {
        Dither::Threshold(level) => pack(img, |_, _, shade| shade < level),
        Dither::Ordered => pack(img, |x, y, shade| shade < bayer(x, y)),
        Dither::FloydSteinberg => diffuse(img, &[(1, 0, 7), (-1, 1, 3), (0, 1, 5), (1, 1, 1)], 16),
        Dither::Atkinson => diffuse(
            img,
            &[
                (1, 0, 1),
                (2, 0, 1),
                (-1, 1, 1),
                (0, 1, 1),
                (1, 1, 1),
                (0, 2, 1),
            ],
            8,
        ),
    }
}

/// Rows of dots that are black where `is_black` says so.
fn pack(img: &GrayImage, is_black: impl Fn(u32, u32, u8) -> bool) -> Vec<u8> {
    let mut rows = Rows::new(img);
    for (x, y, pixel) in img.enumerate_pixels() {
        if is_black(x, y, pixel.0[0]) {
            rows.set(x as usize, y as usize);
        }
    }
    rows.data
}

struct Rows {
    stride: usize,
    data: Vec<u8>,
}

impl Rows {
    fn new(img: &GrayImage) -> Self {
        let stride = img.width().div_ceil(8) as usize;
        Self {
            stride,
            data: vec![0; stride * img.height() as usize],
        }
    }

    fn set(&mut self, x: usize, y: usize) {
        self.data[y * self.stride + x / 8] |= 0x80 >> (x % 8);
    }
}

/// The threshold of the 8 x 8 Bayer matrix at a position, from 2 to 254.
fn bayer(x: u32, y: u32) -> u8 {
    // The rank of a position interleaves the bits of x ^ y and y, lowest
    // bits first, into a number from 0 to 63.
    let (a, b) = (x ^ y, y);
    let rank = (0..3).fold(0, |rank, bit| {
        rank << 2 | (a >> bit & 1) << 1 | (b >> bit & 1)
    });
    (rank * 4 + 2) as u8
}

/// Error diffusion. Each dot is black or white, and what that is too dark or
/// too light goes to neighbours that are still to come: `(dx, dy, weight)`,
/// where the weights are parts of `divisor`.
///
/// Every second row runs from right to left. In a single direction the
/// errors would run into diagonal lines.
fn diffuse(img: &GrayImage, neighbours: &[(i32, usize, i32)], divisor: i32) -> Vec<u8> {
    let width = img.width() as usize;
    let mut rows = Rows::new(img);
    // The errors for the current row and the two after it.
    let mut errors = [vec![0; width], vec![0; width], vec![0; width]];
    for (y, shades) in img.as_raw().chunks_exact(width.max(1)).enumerate() {
        let backwards = y % 2 == 1;
        for step in 0..width {
            let x = if backwards { width - 1 - step } else { step };
            let wanted = i32::from(shades[x]) * SCALE + errors[0][x];
            let printed = if wanted < (WHITE + 1) / 2 * SCALE {
                rows.set(x, y);
                0
            } else {
                WHITE * SCALE
            };
            let error = wanted - printed;
            for &(dx, dy, weight) in neighbours {
                let dx = if backwards { -dx } else { dx };
                if let Some(target) = x
                    .checked_add_signed(dx as isize)
                    .and_then(|x| errors[dy].get_mut(x))
                {
                    *target += error * weight / divisor;
                }
            }
        }
        errors.rotate_left(1);
        errors[2].fill(0);
    }
    rows.data
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Luma;

    const ALL: [Dither; 4] = [
        Dither::Threshold(128),
        Dither::FloydSteinberg,
        Dither::Atkinson,
        Dither::Ordered,
    ];

    fn black_share(img: &GrayImage, dither: Dither) -> f64 {
        let dots: u32 = to_rows(img, dither).iter().map(|b| b.count_ones()).sum();
        f64::from(dots) / f64::from(img.width() * img.height())
    }

    fn even(shade: u8) -> GrayImage {
        GrayImage::from_pixel(96, 96, Luma([shade]))
    }

    #[test]
    fn black_and_white_need_no_pattern() {
        let img = GrayImage::from_fn(20, 9, |x, y| {
            Luma([if (x / 3 + y) % 2 == 0 { 0 } else { 255 }])
        });
        let expected = to_rows(&img, Dither::Threshold(128));
        assert_eq!(expected.len(), 3 * 9);
        for dither in ALL {
            assert_eq!(to_rows(&img, dither), expected, "{dither}");
            assert_eq!(black_share(&even(0), dither), 1.0, "{dither}");
            assert_eq!(black_share(&even(255), dither), 0.0, "{dither}");
        }
    }

    #[test]
    fn the_threshold_is_the_first_white_shade() {
        for (shade, level, black) in [
            (127, 128, 1.0),
            (128, 128, 0.0),
            (128, 129, 1.0),
            (0, 0, 0.0),
            (254, 255, 1.0),
        ] {
            assert_eq!(black_share(&even(shade), Dither::Threshold(level)), black);
        }
    }

    #[test]
    fn patterns_print_as_much_black_as_the_shade_needs() {
        for shade in (15..=240).step_by(15) {
            let expected = 1.0 - f64::from(shade) / 255.0;
            for (dither, tolerance) in [(Dither::FloydSteinberg, 0.02), (Dither::Ordered, 0.02)] {
                let share = black_share(&even(shade), dither);
                assert!(
                    (share - expected).abs() < tolerance,
                    "{dither} {shade}: {share} instead of {expected}"
                );
            }
        }
        // Atkinson drops a part of the error: darker shadows, lighter lights.
        let share = |shade| black_share(&even(shade), Dither::Atkinson);
        assert!(share(230) < 0.05 && share(25) > 0.95);
        assert!((share(128) - 0.5).abs() < 0.05);
    }

    #[test]
    fn the_ordered_pattern_uses_every_threshold_once() {
        let mut levels: Vec<u8> = (0..64).map(|i| bayer(i % 8, i / 8)).collect();
        assert_eq!(bayer(8, 0), bayer(0, 0));
        assert_eq!(bayer(3, 13), bayer(3, 5));
        levels.sort_unstable();
        let expected: Vec<u8> = (0..64).map(|i| i * 4 + 2).collect();
        assert_eq!(levels, expected);
        // Neighbours differ widely, so that even areas get no blotches.
        assert_eq!([bayer(0, 0), bayer(1, 0)], [2, 130]);
        assert_eq!([bayer(0, 1), bayer(1, 1)], [194, 66]);
    }

    #[test]
    fn tiny_images_do_not_reach_outside() {
        for (width, height) in [(1, 1), (1, 5), (2, 1), (9, 1)] {
            for dither in ALL {
                let img = GrayImage::from_pixel(width, height, Luma([100]));
                let rows = to_rows(&img, dither);
                assert_eq!(rows.len() as u32, width.div_ceil(8) * height);
                // The unused bits of a row stay white.
                let used = 0xFFu8 << ((8 - width % 8) % 8);
                let last = width.div_ceil(8) as usize - 1;
                assert_eq!(rows[last] & !used, 0, "{dither}");
            }
        }
    }
}
