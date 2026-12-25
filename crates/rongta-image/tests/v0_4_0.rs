//! Black and white images must give exactly the bytes of version 0.4.0.
//! The digests were taken from the 0.4.0 code before it was changed.

use image::{DynamicImage, GrayImage, Luma};
use rongta_escpos::rp332::nv_logo_define;
use rongta_image::logo;
use rongta_image::stored_logos::LogoList;

/// Black strokes and dots of several widths on white.
fn line_art(width: u32, height: u32) -> GrayImage {
    GrayImage::from_fn(width, height, |x, y| {
        let stripes = (x * 7 + y * 3) % 23 < 9;
        let blocks = (x / 13 + y / 11) % 3 == 0;
        Luma([if stripes ^ blocks { 0 } else { 255 }])
    })
}

/// The pixel formats that black and white PNG files decode to, first those
/// with 8 bits per sample and then those with 16. The two groups can round
/// an exact tie of black and white in opposite directions when scaled, so
/// each has its own digest.
fn formats(img: GrayImage) -> [Vec<DynamicImage>; 2] {
    let img = DynamicImage::ImageLuma8(img);
    [
        vec![
            img.to_luma8().into(),
            img.to_luma_alpha8().into(),
            img.to_rgb8().into(),
            img.to_rgba8().into(),
        ],
        vec![
            img.to_luma16().into(),
            img.to_luma_alpha16().into(),
            img.to_rgb16().into(),
            img.to_rgba16().into(),
        ],
    ]
}

/// Every format of the image with the digest that its bytes must have.
fn cases(width: u32, height: u32, expected: [u64; 2]) -> Vec<(DynamicImage, u64)> {
    formats(line_art(width, height))
        .into_iter()
        .zip(expected)
        .flat_map(|(images, digest)| images.into_iter().map(move |img| (img, digest)))
        .collect()
}

/// 64-bit FNV-1a.
fn digest(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wrongta-{tag}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn stored_logos_keep_the_bytes_of_version_0_4_0() {
    let dir = TempDir::new("nv-0-4-0");
    let path = dir.0.join("logo.png");
    // Image size, paper width and digests of the FS q command.
    for (width, height, paper, expected) in [
        (200, 96, 80, [0x85d7_f73a_0993_a8c8; 2]),
        (577, 40, 80, [0xd64f_75c1_ba20_b223; 2]),
        (
            1000,
            200,
            80,
            [0x7df2_0438_c18f_44fb, 0x6528_392e_a4e9_7c6f],
        ),
        (1000, 200, 58, [0x612f_2afa_333b_8cee; 2]),
        (1730, 151, 76, [0xdc05_1654_15e4_7607; 2]),
    ] {
        for (img, expected) in cases(width, height, expected) {
            img.save(&path).unwrap();
            let mut list = LogoList::default();
            list.add(path.to_str().unwrap(), paper).unwrap();
            let command = nv_logo_define(&list.to_nv_logos().unwrap()).unwrap();
            assert_eq!(
                digest(&command),
                expected,
                "{width}x{height} {:?} on {paper} mm",
                img.color()
            );
        }
    }
}

#[test]
fn printed_images_keep_the_bytes_of_version_0_4_0() {
    // Image size and digests of the bytes sent for 80 mm paper.
    for (width, height, expected) in [
        (200, 96, [0x51f5_71e1_126b_99b4; 2]),
        (577, 260, [0x133b_eb69_988a_9918; 2]),
        (1000, 200, [0x828d_674a_0e0e_3f0a, 0x07c0_40b0_0e9e_9dae]),
        (3001, 99, [0x5013_9024_2214_fd69; 2]),
    ] {
        for (img, expected) in cases(width, height, expected) {
            let bytes = logo::escpos(&img, 80).unwrap();
            assert_eq!(
                digest(&bytes),
                expected,
                "{width}x{height} {:?}",
                img.color()
            );
        }
    }
}
