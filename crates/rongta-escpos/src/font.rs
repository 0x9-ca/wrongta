//! The character shapes of the preview.
//!
//! Origin: every glyph here was drawn for this project, as a few pen strokes
//! on a small grid. Nothing was taken from a font file, from the printer or
//! from Rongta's software. The printer's own letters look different; only the
//! cell sizes agree (font A 12 x 24 dots, font B 9 x 17 dots).
//!
//! # Stroke notation
//!
//! A glyph is a list of strokes separated by spaces. A stroke is a list of
//! points joined by straight lines. A point is a digit `0` to `8` for the
//! column and a letter `a` to `u` for the row: `a` is the top of capital
//! letters, `f` the top of small letters, `q` the base line and `u` the end
//! of descenders. A stroke of one point is a dot. `L` is `0a0q8q`.

use crate::bitmap::Bitmap;

/// The two character sizes of the printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Font {
    A,
    B,
}

impl Font {
    /// Width and height of a character cell in dots.
    pub const fn cell(self) -> (usize, usize) {
        match self {
            Font::A => (12, 24),
            Font::B => (9, 17),
        }
    }
}

/// One character cell. Bit 15 of a row is its leftmost dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Glyph {
    pub rows: [u16; 24],
}

impl Glyph {
    const BLANK: Glyph = Glyph { rows: [0; 24] };

    fn set(&mut self, x: i32, y: i32) {
        if (0..16).contains(&x) && (0..24).contains(&y) {
            self.rows[y as usize] |= 0x8000 >> x;
        }
    }

    fn fill(&mut self, x: std::ops::Range<usize>, y: std::ops::Range<usize>) {
        for y in y {
            for x in x.clone() {
                self.set(x as i32, y as i32);
            }
        }
    }

    /// A line drawn with a square pen of 2 x 2 dots.
    fn line(&mut self, (x0, y0): (i32, i32), (x1, y1): (i32, i32)) {
        let steps = (x1 - x0).abs().max((y1 - y0).abs());
        for i in 0..=steps {
            // Rounded division, also for negative differences.
            let at = |a: i32, b: i32| {
                let n = (b - a) * i * 2 + steps;
                a + n.div_euclid((steps * 2).max(1))
            };
            let (x, y) = (at(x0, x1), at(y0, y1));
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                self.set(x + dx, y + dy);
            }
        }
    }
}

/// How the strokes of a letter are moved to make room for an accent or to
/// make a small letter of a large one.
#[derive(Clone, Copy)]
enum Fit {
    /// As drawn.
    Whole,
    /// Pressed down to leave the top rows free.
    BelowAccent,
    /// Pressed to the left to leave the right edge free.
    Narrow,
    /// Two thirds of the size, on the base line.
    Small,
}

/// Draw the glyph for `c`. `None` if there is no drawing for it.
pub(crate) fn glyph(c: char, font: Font) -> Option<Glyph> {
    let mut out = Glyph::BLANK;
    if box_drawing(&mut out, c, font) {
        return Some(out);
    }
    if let Some((base, accents, fit)) = composed(c) {
        strokes(&mut out, simple(base)?, font, fit);
        for accent in accents {
            strokes(&mut out, accent, font, Fit::Whole);
        }
        return Some(out);
    }
    strokes(&mut out, simple(c)?, font, Fit::Whole);
    Some(out)
}

/// The hollow box for a character without a drawing.
pub(crate) fn missing_glyph(font: Font) -> Glyph {
    let mut out = Glyph::BLANK;
    strokes(&mut out, "0a8a8q0q0a", font, Fit::Whole);
    out
}

/// Write `text` into a picture, the first cell at (`x`, `y`). Whatever is
/// outside the picture is left out.
pub(crate) fn draw_text(picture: &mut Bitmap, text: &str, font: Font, x: usize, y: usize) {
    for (i, c) in text.chars().enumerate() {
        let shape = glyph(c, font).unwrap_or_else(|| missing_glyph(font));
        for (row, bits) in shape.rows.iter().enumerate() {
            for dot in (0..16).filter(|d| bits & (0x8000 >> d) != 0) {
                picture.set(x + i * font.cell().0 + dot, y + row);
            }
        }
    }
}

fn strokes(out: &mut Glyph, text: &str, font: Font, fit: Fit) {
    for stroke in text.split(' ').filter(|s| !s.is_empty()) {
        let mut last = None;
        for point in stroke.as_bytes().as_chunks::<2>().0 {
            // In sixteenths of a grid step, so that scaling keeps precision.
            let x = i32::from(point[0] - b'0') * 16;
            let y = i32::from(point[1] - b'a') * 16;
            let (x, y) = match fit {
                Fit::Whole => (x, y),
                Fit::BelowAccent => (x, 64 + y * 3 / 4),
                Fit::Narrow => (x * 3 / 4, y),
                Fit::Small => (16 + x * 3 / 4, 96 + y * 5 / 8),
            };
            let at = match font {
                Font::A => (1 + (x + 8) / 16, 2 + (y + 8) / 16),
                Font::B => ((x * 6 + 64) / 128, 1 + (y * 7 + 80) / 160),
            };
            out.line(last.unwrap_or(at), at);
            last = Some(at);
        }
    }
}

/// Glyphs that are one drawing. Letters that look the same in two scripts are
/// listed once with all their characters.
const GLYPHS: &[(&str, &str)] = &[
    (" \u{a0}", ""),
    ("!", "4a4k 4p4q"),
    ("\"", "2a2e 6a6e"),
    ("#", "2c2o 6c6o 0g8g 0l8l"),
    ("$", "8e6c2c0e0g2i6i8k8m6o2o0m 4a4q"),
    ("%", "0q8a 1a2a3b3d2e1e0d0b1a 6m7m8n8p7q6q5p5n6m"),
    ("&", "8q1e1c3a4a6c6d0k0o2q4q8k"),
    ("'", "4a4e"),
    ("(", "6a4c3f3l4o6q"),
    (")", "2a4c5f5l4o2q"),
    ("*", "4d4n 0f8l 8f0l"),
    ("+", "4e4o 0j8j"),
    (",\u{201A}", "4o4q2t"),
    ("-\u{ad}", "1j7j"),
    (".", "3p4p4q3q3p"),
    ("/", "0q8a"),
    ("0", "3a5a7c7o5q3q1o1c3a"),
    ("1", "1d4a4q 1q7q"),
    ("2", "0d0c2a6a8c8f0q8q"),
    ("3З", "0c2a6a8c8f6h3h 6h8j8o6q2q0o"),
    ("4", "6q6a0l8l"),
    ("5", "8a1a0h2g6g8i8o6q2q0o"),
    ("6", "7a4a1d0h0o2q6q8o8j6h2h0j"),
    ("7", "0a8a8c3q"),
    ("8", "2a6a8c8f6h2h0f0c2a 2h0j0o2q6q8o8j6h"),
    ("9", "1q4q7n8j8c6a2a0c0h2j6j8h"),
    (":", "3g4g4h3h3g 3o4o4p3p3o"),
    (";", "3g4g4h3h3g 4n4p2s"),
    ("<", "7d1j7p"),
    ("=", "0g8g 0m8m"),
    (">", "1d7j1p"),
    ("?", "0d0c2a6a8c8e4i4k 4p4q"),
    ("@", "6k4k3j3g4f6f6k7k8j8c6a2a0c0o2q7q"),
    ("AΑА", "0q4a8q 1l7l"),
    ("BΒВ", "0a0q6q8o8j6h0h 0a6a7c7f6h"),
    ("CС", "8c6a2a0c0o2q6q8o"),
    ("D", "0a0q5q8n8d5a0a"),
    ("EΕЕ", "8a0a0q8q 0h6h"),
    ("F", "8a0a0q 0h6h"),
    ("G", "8c6a2a0c0o2q6q8o8i5i"),
    ("HΗН", "0a0q 8a8q 0h8h"),
    ("IΙІ", "1a7a 4a4q 1q7q"),
    ("JЈ", "3a8a 6a6o4q2q0o"),
    ("KΚК", "0a0q 8a0i8q"),
    ("L", "0a0q8q"),
    ("MΜМ", "0q0a4g8a8q"),
    ("NΝ", "0q0a8q8a"),
    ("OΟО", "2a6a8c8o6q2q0o0c2a"),
    ("PΡР", "0q0a6a8c8g6i0i"),
    ("Q", "2a6a8c8o6q2q0o0c2a 5m8r"),
    ("R", "0q0a6a8c8g6i0i 4i8q"),
    ("SЅ", "8c6a2a0c0f2h6h8j8o6q2q0o"),
    ("TΤТ", "0a8a 4a4q"),
    ("U", "0a0o2q6q8o8a"),
    ("V", "0a4q8a"),
    ("W", "0a2q4h6q8a"),
    ("XΧХ", "0a8q 8a0q"),
    ("YΥ", "0a4i8a 4i4q"),
    ("ZΖ", "0a8a0q8q"),
    ("[", "6a3a3q6q"),
    ("\\", "0a8q"),
    ("]", "2a5a5q2q"),
    ("^", "1e4a7e"),
    ("_", "0s8s"),
    ("`", "3a5d"),
    ("aа", "1f6f8h8q 8k2k0m0o2q6q8o"),
    ("b", "0a0q 0h2f6f8h8o6q2q0o"),
    ("cс", "8h6f2f0h0o2q6q8o"),
    ("d", "8a8q 8h6f2f0h0o2q6q8o"),
    ("eе", "0k8k8h6f2f0h0o2q6q8o"),
    ("f", "7a5a3c3q 0g6g"),
    ("g", "8f8s6u2u0t 8h6f2f0h0n2p6p8n"),
    ("h", "0a0q 0h2f6f8h8q"),
    ("iі", "2f4f4q 1q7q 4a4b"),
    ("jј", "3f6f6s4u1u 6a6b"),
    ("k", "0a0q 7f0l 3j8q"),
    ("l", "2a4a4q 1q7q"),
    ("m", "0f0q 0h1f3f4h4q 4h5f7f8h8q"),
    ("n", "0f0q 0h2f6f8h8q"),
    ("oοо", "2f6f8h8o6q2q0o0h2f"),
    ("pр", "0f0u 0h2f6f8h8o6q2q0o"),
    ("q", "8f8u 8h6f2f0h0o2q6q8o"),
    ("r", "1f1q 1i4f7f8g"),
    ("sѕ", "8h6f2f0h0i2k6k8m8o6q2q0o"),
    ("t", "3a3o5q7q 0f7f"),
    ("u", "0f0o2q5q8n 8f8q"),
    ("vν", "0f4q8f"),
    ("w", "0f2q4j6q8f"),
    ("xх", "0f8q 8f0q"),
    ("yу", "0f4p 8f3u1u"),
    ("z", "0f8f0q8q"),
    ("{", "6a5a4b4g2i4k4p5q6q"),
    ("|", "4a4s"),
    ("}", "2a3a4b4g6i4k4p3q2q"),
    ("~", "0k2i6k8i"),
    // Punctuation, currency and signs.
    ("¡", "4a4b 4g4q"),
    ("¢", "8h6f2f0h0o2q6q8o 4c4t"),
    ("£", "8c6a4a2c2n0q8q 0i6i"),
    ("¤", "2f6f7g7l6m2m1l1g2f 0d1f 8d7f 0o1m 8o7m"),
    ("¥", "0a4i8a 4i4q 1k7k 1n7n"),
    ("€", "8c6a3a1c1o3q6q8o 0g6g 0k6k"),
    ("\u{20A7}", "0q0a3a4c4f3h0h 6c6q8q 4g8g"),
    ("ƒ", "7a5a4c3s2u0u 1i7i"),
    ("¦", "4a4h 4k4s"),
    ("§", "7b6a2a1b1d7i7k6l 2f1g1i7n7p6q2q1p"),
    ("©", "2c6c8e8m6o2o0m0e2c 6g5f3f2g2k3l5l6k"),
    ("®", "2c6c8e8m6o2o0m0e2c 3l3f5f5i3i 4i6l"),
    ("™", "0a3a 1a1g 4g4a6d8a8g"),
    ("ª", "2a5a6b6h 6d3d2e2g3h6h 2k6k"),
    ("º", "3a5a6b6g5h3h2g2b3a 2k6k"),
    ("°", "3a5a6b6d5e3e2d2b3a"),
    ("«", "4g0k4o 8g4k8o"),
    ("»", "0g4k0o 4g8k4o"),
    ("‹", "6g2k6o"),
    ("›", "2g6k2o"),
    ("‘", "5a3c3e"),
    ("’", "5a5c3e"),
    ("“", "3a1c1e 7a5c5e"),
    ("”", "3a3c1e 7a7c5e"),
    ("„", "3o3q1s 7o7q5s"),
    ("…", "0q 4q 8q"),
    ("•", "2h6h 2i6i 2k6k 2l6l"),
    ("·∙", "3i4i4j3j3i"),
    ("–", "0j8j"),
    ("—―", "0j8j 0k8k"),
    ("‗", "0p8p 0t8t"),
    ("¬", "0j8j8n"),
    ("⌐", "8j0j0n"),
    ("±", "4d4l 0h8h 0p8p"),
    ("²", "2b3a5a6b6c2h6h"),
    ("³", "2a6a4c6d6g5h2h"),
    ("¹", "2c4a4h 2h6h"),
    ("ⁿ", "2a2h 2b3a5a6b6h"),
    ("¼", "0b2a2g 0q8a 5j5n8n 7l7q"),
    ("½", "0b2a2g 0q8a 5l6k8k8m5q8q"),
    ("¾", "0a3a1c3d3f2g0g 0q8a 5j5n8n 7l7q"),
    ("¿", "4a4b 4g4i0m0o2q6q8o8n"),
    ("×", "1e7n 7e1n"),
    ("÷", "0j8j 4e4f 4n4o"),
    ("¶", "8q8a2a0c0f2h5h 5a5q"),
    ("†", "4a4q 1e7e"),
    ("‡", "4a4q 1e7e 1l7l"),
    ("‰", "0q7a 1a2a3b3d2e1e0d0b1a 2n3m4n4p3q2p2n 6n7m8n8p7q6p6n"),
    ("№", "0q0a4q4a 6d8d8h6h6d 6l8l"),
    ("√", "0j2j4q8a"),
    ("∞", "1h3h5m7m8l8i7h5h3m1m0l0i1h"),
    ("∩", "0q0d2a6a8d8q"),
    ("≈", "0h2f6h8f 0n2l6n8l"),
    ("≡", "0e8e 0j8j 0o8o"),
    ("≤", "7b1g7l 1p7p"),
    ("≥", "1b7g1l 1p7p"),
    ("⌠", "4u4c5a7a8c"),
    ("⌡", "4a4s3u1u0s"),
    // Latin letters that are not a letter with an accent.
    ("Æ", "8a3a0q 4a4q8q 4h8h 1l4l"),
    ("æ", "1f3f4g4p3q1q0o0m1k7k 4k8k8h7f5f4h 4o5q7q8o"),
    ("ÐĐ", "1a1q5q8n8d5a1a 0h4h"),
    ("ð", "2f6f8h8o6q2q0o0h2f 3a8h 3e7b"),
    ("đ", "8a8q 8h6f2f0h0o2q6q8o 4c8c"),
    ("Ø", "2a6a8c8o6q2q0o0c2a 0q8a"),
    ("ø", "2f6f8h8o6q2q0o0h2f 0q8f"),
    ("Þ", "0a0q 0d6d8f8k6m0m"),
    ("þ", "0a0u 0h2f6f8h8o6q2q0o"),
    ("ß", "0q0c2a5a7c7e5h8k8o6q3q"),
    ("Œ", "8a2a0c0o2q8q 4a4q 4h7h"),
    ("œ", "2f3f4h4o3q1q0o0h1f2f 4h5f7f8h8k4k 4o5q7q8o"),
    ("ı", "2f4f4q 1q7q"),
    ("Ł", "1a1q8q 0k5g"),
    ("ł", "2a4a4q 1q7q 2k6g"),
    // Greek.
    ("ΓГ", "0q0a8a"),
    ("Δ", "0q4a8q0q"),
    ("Θ", "2a6a8c8o6q2q0o0c2a 2i6i"),
    ("Λ", "0q4a8q"),
    ("Ξ", "0a8a 1h7h 0q8q"),
    ("ΠП", "0q0a8a8q"),
    ("Σ", "8a0a4i0q8q"),
    ("ΦФ", "4a4q 2d6d8f8l6n2n0l0f2d"),
    ("Ψ", "4a4q 0a0g2j6j8g8a"),
    ("Ω", "0q3q3o0l0c2a6a8c8l5o5q8q"),
    ("α", "8f5n3q1q0o0h1f3f5i8q"),
    ("β", "0u0c2a5a7c7e5h2h 5h8k8o6q2q0o"),
    ("γ", "0f4n4u 8f4n"),
    ("δ", "7a2a2c6g8j8o6q2q0o0j2h5g"),
    ("ε", "8g6f2f0h0i2k5k 2k0m0o2q6q8p"),
    ("ζ", "1a7a2h0l0o2q6q6s4u"),
    ("η", "0f0q 0h2f6f8h8u"),
    ("θ", "3a5a7d7n5q3q1n1d3a 1i7i"),
    ("ι", "3f3o5q6q"),
    ("κк", "0f0q 7f0l 3j8q"),
    ("λ", "1a3a8q 4h0q"),
    ("μµ", "0f0u 0o2q5q8n 8f8q"),
    ("ξ", "7a1b1e2g6g 2g0j0n2q6q7s5u"),
    ("π", "0f8f 2f2q 6f6q"),
    ("ρ", "0u0h2f6f8h8o6q2q0o"),
    ("ς", "8g6f2f0h0o2q6q6s4u"),
    ("σ", "8f2f0h0o2q5q7o7h5f"),
    ("τ", "0f8f 4f4o5q7q"),
    ("υ", "0f0o2q6q8o8f"),
    ("φф", "4a4u 2f6f8h8o6q2q0o0h2f"),
    ("χ", "0f8u 8f0u"),
    ("ψ", "4a4u 0f0n2p6p8n8f"),
    ("ω", "1f0h0o1q3q4o4j 4o5q7q8o8h7f"),
    // Cyrillic.
    ("Б", "8a0a0q6q8o8j6h0h"),
    ("Д", "1p3a7a7p 0s0p8p8s"),
    ("Ж", "4a4q 0a4i0q 8a4i8q"),
    ("И", "0a0q8a8q"),
    ("Л", "0q2o3a8a8q"),
    ("У", "0a4j 8a3q1q"),
    ("Ц", "0a0q8q8t 7a7q"),
    ("Ч", "0a0g2i8i 8a8q"),
    ("Ш", "0a0q8q8a 4a4q"),
    ("Щ", "0a0q8q8t 7a7q 3a3q"),
    ("Ъ", "0a2a2q6q8o8j6h2h"),
    ("Ы", "0a0q3q5o5j3h0h 8a8q"),
    ("Ь", "0a0q6q8o8j6h0h"),
    ("Э", "0c2a6a8c8o6q2q0o 3h8h"),
    ("Ю", "0a0q 0h3h 5a7a8c8o7q5q3o3c5a"),
    ("Я", "8q8a2a0c0g2i8i 4i0q"),
    ("б", "7a2c0f0o2q6q8o8j6h2h0j"),
    ("в", "0f0q6q8o8m6k0k 0f5f7g7i6k"),
    ("г", "0q0f7f"),
    ("д", "1p3f7f7p 0s0p8p8s"),
    ("ж", "4f4q 0f4k0q 8f4k8q"),
    ("з", "0h2f6f8h8i6k3k 6k8m8o6q2q0o"),
    ("и", "0f0q8f8q"),
    ("л", "0q2o3f8f8q"),
    ("м", "0q0f4l8f8q"),
    ("н", "0f0q 8f8q 0k8k"),
    ("п", "0q0f8f8q"),
    ("т", "0f8f 4f4q"),
    ("ц", "0f0q8q8t 7f7q"),
    ("ч", "0f0j2l8l 8f8q"),
    ("ш", "0f0q8q8f 4f4q"),
    ("щ", "0f0q8q8t 7f7q 3f3q"),
    ("ъ", "0f2f2q6q8o8m6k2k"),
    ("ы", "0f0q3q5o5m3k0k 8f8q"),
    ("ь", "0f0q6q8o8m6k0k"),
    ("э", "0h2f6f8h8o6q2q0o 3k8k"),
    ("ю", "0f0q 0k3k 5f7f8h8o7q5q3o3h5f"),
    ("я", "8q8f2f0h0j2l8l 4l0q"),
    ("Ђ", "0a7a 3a3q 3i5g7g8i8o6q5q"),
    ("ђ", "0d5d 2a2q 2h4f6f8h8s6u4u"),
    ("Є", "8c6a2a0c0o2q6q8o 0h5h"),
    ("є", "8h6f2f0h0o2q6q8o 0k5k"),
    ("Љ", "0q1o2a5a5q7q8o8j7h5h"),
    ("љ", "0q1o2f5f5q7q8o8m7k5k"),
    ("Њ", "0a0q 5a5q7q8o8j7h0h"),
    ("њ", "0f0q 5f5q7q8o8m7k0k"),
    ("Ћ", "0a7a 3a3q 3i5g7g8i8q"),
    ("ћ", "0d5d 2a2q 2h4f6f8h8q"),
    ("Џ", "0a0q8q8a 4q4t"),
    ("џ", "0f0q8q8f 4q4t"),
    ("Ґ", "0q0c8c8a"),
    ("ґ", "0q0g7g7e"),
    // Half-width Katakana. The small forms are scaled from the large ones.
    ("｡", "1n3n3q1q1n"),
    ("｢", "7a4a4j"),
    ("｣", "4h4q1q"),
    ("､", "1n3q"),
    ("･", "3i4i4j3j3i"),
    ("ｦ", "0c8c7i5n1q 0h7h"),
    ("ｰ", "0i8i"),
    ("ｱ", "0b8b8d5g 4f4j3n0q"),
    ("ｲ", "8a5f0j 5f5q"),
    ("ｳ", "4a4d 0h0d8d8g6m2q"),
    ("ｴ", "1c7c 4c4o 0o8o"),
    ("ｵ", "0e8e 5a5q3p 5e0n"),
    ("ｶ", "0e8e7o6q4p 4a3i0q"),
    ("ｷ", "0f8d 0k8i 3a5q"),
    ("ｸ", "3a0g 3c8c7i2q"),
    ("ｹ", "2a0h 1e8e 5e5k2q"),
    ("ｺ", "0c8c8p 0p8p"),
    ("ｻ", "0e8e 2a2j 6a6k2q"),
    ("ｼ", "1b3d 0g2i 1q5n8e"),
    ("ｽ", "0c7c5j0q 4j8q"),
    ("ｾ", "0h8e6j 2a2o4q8q"),
    ("ｿ", "0b2g 8b6j1q"),
    ("ﾀ", "3a0g 2d8d7i2q 2h6l"),
    ("ﾁ", "7a1c 0h8h 4b4k1q"),
    ("ﾂ", "0c1g 3b4f 8c6k1q"),
    ("ﾃ", "1b7b 0h8h 4h4l1q"),
    ("ﾄ", "2a2q 2g8k"),
    ("ﾅ", "0f8f 4a4k1q"),
    ("ﾆ", "1d7d 0o8o"),
    ("ﾇ", "0c7c5j0q 2g8o"),
    ("ﾈ", "4a4d 0d7d0m 4i4q 5j8m"),
    ("ﾉ", "7b5j0q"),
    ("ﾊ", "3c0p 5c8p"),
    ("ﾋ", "0a0o2q8q 0i7f"),
    ("ﾌ", "0c8c7i2q"),
    ("ﾍ", "0k3e8o"),
    ("ﾎ", "0e8e 4a4q 1i0n 7i8n"),
    ("ﾏ", "0c8c4k 2h5o"),
    ("ﾐ", "1a7c 1h7j 0n8q"),
    ("ﾑ", "4a0o7n 5i8q"),
    ("ﾒ", "7a5i0q 1f7n"),
    ("ﾓ", "1b7b 0h8h 3b3o5q8q"),
    ("ﾔ", "0f8d7h6j 2a4q"),
    ("ﾕ", "1d6d6o 0o8o"),
    ("ﾖ", "1b7b7p1p 1i7i"),
    ("ﾗ", "1b7b 0g8g7l2q"),
    ("ﾘ", "1a1j 7a7k3q"),
    ("ﾙ", "2b2i0q 5a5p8k"),
    ("ﾚ", "1a1p8i"),
    ("ﾛ", "0c8c8p0p0c"),
    ("ﾜ", "0h0c8c7j3q"),
    ("ﾝ", "0c3f 0q5n8e"),
    ("ﾞ", "0a1c 3a4c"),
    ("ﾟ", "1a3a3c1c1a"),
    // Accents on their own.
    ("´΄", ACUTE),
    ("¨", DIAERESIS),
    ("ˆ", CIRCUMFLEX),
    ("˜", TILDE),
    ("¯", "1b7b"),
    ("¸", CEDILLA),
    ("ˇ", CARON),
    ("˘", BREVE),
    ("˙", DOT),
    ("˛", OGONEK),
    ("˝", DOUBLE_ACUTE),
    ("΅", "1a 7a 4d5a"),
];

const GRAVE: &str = "2a5c";
const ACUTE: &str = "3c6a";
const CIRCUMFLEX: &str = "1c4a7c";
const TILDE: &str = "0c2a5c7a";
const DIAERESIS: &str = "2b 6b";
const RING: &str = "3a5a5c3c3a";
const CARON: &str = "1a4c7a";
const BREVE: &str = "1a2c6c7a";
const DOT: &str = "4b";
const DOUBLE_ACUTE: &str = "1c3a 5c7a";
const CEDILLA: &str = "4q5s3u";
const OGONEK: &str = "7q5s7u";
/// The caron of tall letters, which stands beside them.
const APOSTROPHE: &str = "8a7e";

/// Letters with an accent: the accent and pairs of letter and base.
const ACCENTED: &[(&str, &str)] = &[
    (GRAVE, "ÀAÈEÌIÒOÙUàaèeìıòoùu"),
    (
        ACUTE,
        "ÁAÉEÍIÓOÚUÝYĆCŃNŚSŹZĹLŔRáaéeíıóoúuýyćcńnśsźzĺlŕrΆΑΈΕΉΗΊΙΌΟΎΥΏΩάαέεήηίιόούυώωЃГѓгЌКќк",
    ),
    (CIRCUMFLEX, "ÂAÊEÎIÔOÛUâaêeîıôoûu"),
    (TILDE, "ÃAÑNÕOãañnõo"),
    (DIAERESIS, "ÄAËEÏIÖOÜUŸYäaëeïıöoüuÿyΪΙΫΥϊιϋυЁЕёеЇІїı"),
    (RING, "ÅAŮUåaůu"),
    (CARON, "ČCĎDĚEŇNŘRŠSŤTŽZčcěeňnřršsžz"),
    (BREVE, "ĂAăaЎУўуЙИйи"),
    (DOT, "ŻZżz"),
    (DOUBLE_ACUTE, "ŐOŰUőoűu"),
    (CEDILLA, "ÇCŞSŢTçcşsţt"),
    (OGONEK, "ĄAĘEąaęe"),
    (APOSTROPHE, "ĽLďdľlťt"),
];

/// Small Katakana and the large forms.
const SMALL_KANA: &str = "ｧｱｨｲｩｳｪｴｫｵｬﾔｭﾕｮﾖｯﾂ";

/// Find `c` in a list of pairs and return its partner.
fn partner(pairs: &str, c: char) -> Option<char> {
    let mut chars = pairs.chars();
    while let (Some(a), Some(b)) = (chars.next(), chars.next()) {
        if a == c {
            return Some(b);
        }
    }
    None
}

fn simple(c: char) -> Option<&'static str> {
    GLYPHS
        .iter()
        .find(|(chars, _)| chars.contains(c))
        .map(|(_, strokes)| *strokes)
}

/// Base letter, accents and fit of a composed character.
fn composed(c: char) -> Option<(char, &'static [&'static str], Fit)> {
    match c {
        'ΐ' => return Some(('ι', &["1a 7a 4d5a"], Fit::Whole)),
        'ΰ' => return Some(('υ', &["1a 7a 4d5a"], Fit::Whole)),
        _ => {}
    }
    if let Some(base) = partner(SMALL_KANA, c) {
        return Some((base, &[], Fit::Small));
    }
    for (accent, pairs) in ACCENTED {
        let Some(base) = partner(pairs, c) else {
            continue;
        };
        let fit = match *accent {
            APOSTROPHE => Fit::Narrow,
            CEDILLA | OGONEK => Fit::Whole,
            // Small letters leave the top free by themselves, except l.
            _ if base.is_uppercase() || base == 'l' => Fit::BelowAccent,
            _ => Fit::Whole,
        };
        return Some((base, std::slice::from_ref(accent), fit));
    }
    None
}

/// Weight of the arms (left, right, up, down) of a line-drawing character:
/// 0 none, 1 single, 2 double.
fn arms(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [1, 1, 0, 0],
        '│' => [0, 0, 1, 1],
        '┌' => [0, 1, 0, 1],
        '┐' => [1, 0, 0, 1],
        '└' => [0, 1, 1, 0],
        '┘' => [1, 0, 1, 0],
        '├' => [0, 1, 1, 1],
        '┤' => [1, 0, 1, 1],
        '┬' => [1, 1, 0, 1],
        '┴' => [1, 1, 1, 0],
        '┼' => [1, 1, 1, 1],
        '═' => [2, 2, 0, 0],
        '║' => [0, 0, 2, 2],
        '╒' => [0, 2, 0, 1],
        '╓' => [0, 1, 0, 2],
        '╔' => [0, 2, 0, 2],
        '╕' => [2, 0, 0, 1],
        '╖' => [1, 0, 0, 2],
        '╗' => [2, 0, 0, 2],
        '╘' => [0, 2, 1, 0],
        '╙' => [0, 1, 2, 0],
        '╚' => [0, 2, 2, 0],
        '╛' => [2, 0, 1, 0],
        '╜' => [1, 0, 2, 0],
        '╝' => [2, 0, 2, 0],
        '╞' => [0, 2, 1, 1],
        '╟' => [0, 1, 2, 2],
        '╠' => [0, 2, 2, 2],
        '╡' => [2, 0, 1, 1],
        '╢' => [1, 0, 2, 2],
        '╣' => [2, 0, 2, 2],
        '╤' => [2, 2, 0, 1],
        '╥' => [1, 1, 0, 2],
        '╦' => [2, 2, 0, 2],
        '╧' => [2, 2, 1, 0],
        '╨' => [1, 1, 2, 0],
        '╩' => [2, 2, 2, 0],
        '╪' => [2, 2, 1, 1],
        '╫' => [1, 1, 2, 2],
        '╬' => [2, 2, 2, 2],
        _ => return None,
    })
}

/// Lines and blocks, which fill the cell to its edges so that neighbours
/// join. Returns false if `c` is neither.
fn box_drawing(out: &mut Glyph, c: char, font: Font) -> bool {
    let (w, h) = font.cell();
    match c {
        '█' => out.fill(0..w, 0..h),
        '▄' => out.fill(0..w, h / 2..h),
        '▀' => out.fill(0..w, 0..h / 2),
        '▌' => out.fill(0..w / 2, 0..h),
        '▐' => out.fill(w / 2..w, 0..h),
        '■' => out.fill(w / 6..w - w / 6, h / 3..h - h / 4),
        '░' | '▒' | '▓' => {
            for y in 0..h {
                for x in 0..w {
                    let dark = match c {
                        '░' => x % 4 == y % 2 * 2 && y % 2 == 0 || x % 4 == 2 && y % 4 == 2,
                        '▒' => (x + y) % 2 == 0,
                        _ => !(x % 2 == 0 && (x / 2 + y) % 2 == 0),
                    };
                    if dark {
                        out.set(x as i32, y as i32);
                    }
                }
            }
        }
        _ => {
            let Some([left, right, up, down]) = arms(c) else {
                return false;
            };
            // Thickness of a line, and the start of a single line and of the
            // two lines of a double one, across and down the cell.
            let (thick, [cx, x0, x1], [cy, y0, y1]) = match font {
                Font::A => (2, [5, 3, 7], [11, 9, 13]),
                Font::B => (1, [4, 3, 5], [8, 7, 9]),
            };
            // Horizontal arms, then vertical ones with x and y exchanged.
            for (swap, [low, high], [before, after], length, along, across) in [
                (
                    false,
                    [left, right],
                    [up, down],
                    w,
                    [cx, x0, x1],
                    [cy, y0, y1],
                ),
                (
                    true,
                    [up, down],
                    [left, right],
                    h,
                    [cy, y0, y1],
                    [cx, x0, x1],
                ),
            ] {
                let mut bar = |line: usize, from: usize, to: usize| {
                    if swap {
                        out.fill(line..line + thick, from..to);
                    } else {
                        out.fill(from..to, line..line + thick);
                    }
                };
                for (weight, opposite, to_high) in [(low, high, false), (high, low, true)] {
                    // Where an arm ends that must reach a line on one side,
                    // the nearer or the farther of a double one.
                    let near = if to_high { along[2] } else { along[1] };
                    let far = if to_high { along[1] } else { along[2] };
                    let mut arm = |line: usize, end: usize| {
                        if to_high {
                            bar(line, end, length);
                        } else {
                            bar(line, 0, end + thick);
                        }
                    };
                    match weight {
                        1 => arm(
                            across[0],
                            match (before, after) {
                                (2, 2) if opposite == 0 => near,
                                (2, 2) => along[0],
                                (2, _) | (_, 2) => far,
                                _ => along[0],
                            },
                        ),
                        2 => {
                            for (line, side, other) in
                                [(across[1], before, after), (across[2], after, before)]
                            {
                                arm(
                                    line,
                                    match (side, other) {
                                        (2, _) => near,
                                        (0, 2) => far,
                                        _ => along[0],
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codepage::CodePage;

    #[test]
    fn every_character_of_every_page_has_a_shape() {
        for font in [Font::A, Font::B] {
            for page in CodePage::ALL {
                for byte in 0x20..=0xFFu8 {
                    let Some(c) = page.decode_byte(byte) else {
                        continue;
                    };
                    let g = glyph(c, font).unwrap_or_else(|| panic!("no drawing for {c:?}"));
                    assert_eq!(g == Glyph::BLANK, matches!(c, ' ' | '\u{a0}'), "{c:?}");
                }
            }
            assert!(glyph('\u{6F22}', font).is_none());
            assert_ne!(missing_glyph(font), Glyph::BLANK);
        }
    }

    #[test]
    fn letters_stay_inside_their_cell_with_a_gap() {
        for font in [Font::A, Font::B] {
            let (w, h) = font.cell();
            for c in (' '..='~').chain("ÄÖÜäöüßéèçñÅŁžЖщΩ€".chars()) {
                let g = glyph(c, font).unwrap();
                // The last column is free, so neighbours do not touch.
                for (y, row) in g.rows.iter().enumerate() {
                    assert_eq!(row << (w - 1), 0, "{c:?} reaches the right edge");
                    assert!(y < h || *row == 0, "{c:?} leaves the cell below");
                }
            }
        }
    }

    #[test]
    fn no_two_ascii_characters_look_the_same() {
        for font in [Font::A, Font::B] {
            let mut seen = std::collections::HashMap::new();
            for c in ' '..='~' {
                if let Some(other) = seen.insert(glyph(c, font).unwrap().rows, c) {
                    panic!("{c:?} looks like {other:?}");
                }
            }
        }
    }

    #[test]
    fn strokes_use_only_the_grid() {
        let accents = ACCENTED.iter().map(|(accent, _)| *accent);
        for text in GLYPHS.iter().map(|(_, s)| *s).chain(accents) {
            for stroke in text.split(' ').filter(|s| !s.is_empty()) {
                assert_eq!(stroke.len() % 2, 0, "{text}");
                for point in stroke.as_bytes().chunks(2) {
                    assert!(matches!(point, [b'0'..=b'8', b'a'..=b'u']), "{text}");
                }
            }
        }
    }

    #[test]
    fn lines_join_at_the_cell_edges() {
        for font in [Font::A, Font::B] {
            let (w, h) = font.cell();
            let edge = |c, x: usize| -> Vec<bool> {
                let g = glyph(c, font).unwrap();
                (0..h).map(|y| g.rows[y] << x & 0x8000 != 0).collect()
            };
            for (left, right) in [('─', '┤'), ('═', '╝'), ('╔', '╦'), ('╙', '┼'), ('╒', '╪')]
            {
                assert_eq!(edge(left, w - 1), edge(right, 0), "{left}{right}");
            }
            let row = |c, y: usize| glyph(c, font).unwrap().rows[y];
            for (above, below) in [('│', '┴'), ('║', '╝'), ('╦', '╩'), ('╤', '┘')] {
                assert_eq!(row(above, h - 1), row(below, 0), "{above}{below}");
            }
        }
    }
}
