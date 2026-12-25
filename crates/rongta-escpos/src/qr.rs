//! QR code encoder (model 2, ISO/IEC 18004), to preview the codes a printer
//! makes itself and to find out how large they get.
//!
//! The data goes into one segment: digits, the 45 characters of the
//! alphanumeric set, or bytes. A printer may divide mixed data into several
//! segments and arrive at a smaller code, and it may choose another mask. A
//! code drawn here therefore holds the same content, but need not look the
//! same dot for dot.

use crate::symbols::SymbolError;
use crate::QrErrorCorrection;

/// Smallest and largest version, 21 and 177 modules wide.
const VERSIONS: std::ops::RangeInclusive<usize> = 1..=40;

/// Error correction bytes per block, for the levels L, M, Q, H and the
/// versions 1 to 40.
const EC_BYTES: [[u8; 40]; 4] = [
    [
        7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28, 30,
        30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
    [
        10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28, 28,
        28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    ],
    [
        13, 22, 18, 26, 18, 24, 18, 22, 20, 24, 28, 26, 24, 20, 30, 24, 28, 28, 26, 30, 28, 30, 30,
        30, 30, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
    [
        17, 28, 22, 16, 22, 28, 26, 26, 24, 28, 24, 28, 22, 24, 24, 30, 28, 28, 26, 28, 30, 24, 30,
        30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
];

/// Number of blocks, in the same order.
const BLOCKS: [[u8; 40]; 4] = [
    [
        1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13,
        14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25,
    ],
    [
        1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21, 23,
        25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
    ],
    [
        1, 1, 2, 2, 4, 4, 6, 6, 8, 8, 8, 10, 12, 16, 12, 17, 16, 18, 21, 20, 23, 23, 25, 27, 29,
        34, 34, 35, 38, 40, 43, 45, 48, 51, 53, 56, 59, 62, 65, 68,
    ],
    [
        1, 1, 2, 4, 4, 4, 5, 6, 8, 8, 11, 11, 16, 16, 18, 16, 19, 21, 25, 25, 25, 34, 30, 32, 35,
        37, 40, 42, 45, 48, 51, 54, 57, 60, 63, 66, 70, 74, 77, 81,
    ],
];

const ALPHANUMERIC: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ $%*+-./:";

fn level_index(level: QrErrorCorrection) -> usize {
    match level {
        QrErrorCorrection::Low => 0,
        QrErrorCorrection::Medium => 1,
        QrErrorCorrection::Quartile => 2,
        QrErrorCorrection::High => 3,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Numeric,
    Alphanumeric,
    Bytes,
}

impl Mode {
    fn of(data: &[u8]) -> Self {
        if data.iter().all(u8::is_ascii_digit) {
            Mode::Numeric
        } else if data.iter().all(|b| ALPHANUMERIC.contains(b)) {
            Mode::Alphanumeric
        } else {
            Mode::Bytes
        }
    }

    fn indicator(self) -> u32 {
        match self {
            Mode::Numeric => 1,
            Mode::Alphanumeric => 2,
            Mode::Bytes => 4,
        }
    }

    /// Width of the length field.
    fn length_bits(self, version: usize) -> usize {
        let class = match version {
            1..=9 => 0,
            10..=26 => 1,
            _ => 2,
        };
        match self {
            Mode::Numeric => [10, 12, 14][class],
            Mode::Alphanumeric => [9, 11, 13][class],
            Mode::Bytes => [8, 16, 16][class],
        }
    }

    fn data_bits(self, len: usize) -> usize {
        match self {
            Mode::Numeric => len / 3 * 10 + [0, 4, 7][len % 3],
            Mode::Alphanumeric => len / 2 * 11 + len % 2 * 6,
            Mode::Bytes => len * 8,
        }
    }
}

/// Modules per side.
const fn size_of(version: usize) -> usize {
    version * 4 + 17
}

/// Centres of the alignment patterns along one side.
fn alignment_centres(version: usize) -> Vec<usize> {
    if version == 1 {
        return Vec::new();
    }
    let count = version / 7 + 2;
    let step = if version == 32 {
        26
    } else {
        (version * 4 + count * 2 + 1) / (count * 2 - 2) * 2
    };
    let last = size_of(version) - 7;
    let mut out: Vec<usize> = (0..count - 1).map(|i| last - i * step).collect();
    out.push(6);
    out.reverse();
    out
}

/// Bytes for data and error correction together.
fn total_bytes(version: usize) -> usize {
    let size = size_of(version);
    let centres = alignment_centres(version).len();
    // Finder patterns with separators and format bits, timing patterns, and
    // the one module that is always dark.
    let mut used = 3 * 64 + 2 * 15 + 1 + 2 * (size - 16);
    if centres > 0 {
        // Three corners have no alignment pattern; those on a timing pattern
        // share five modules with it.
        used += (centres * centres - 3) * 25 - (centres - 2) * 2 * 5;
    }
    if version >= 7 {
        used += 2 * 18;
    }
    (size * size - used) / 8
}

fn data_bytes(version: usize, level: usize) -> usize {
    total_bytes(version)
        - usize::from(EC_BYTES[level][version - 1]) * usize::from(BLOCKS[level][version - 1])
}

/// The smallest version that holds `len` characters stored in `mode`.
fn smallest_version(mode: Mode, len: usize, level: usize) -> Option<usize> {
    let bits = mode.data_bits(len);
    VERSIONS
        .into_iter()
        .find(|v| 4 + mode.length_bits(*v) + bits <= data_bytes(*v, level) * 8)
}

/// The smallest version that holds the data.
fn version_for(data: &[u8], level: usize) -> Result<usize, SymbolError> {
    smallest_version(Mode::of(data), data.len(), level).ok_or(SymbolError {
        reason: "the data is too long for a QR code with this error correction",
    })
}

/// Modules per side of the code for `data`, without the blank margin of four
/// modules that a scanner needs.
pub fn modules(data: &[u8], level: QrErrorCorrection) -> Result<usize, SymbolError> {
    version_for(data, level_index(level)).map(size_of)
}

/// The largest number of modules per side a printer may need for `data`. It
/// is reached if the printer stores digits and capital letters as bytes
/// instead of packing them. Which of the two the RP332 does is not known, so
/// this is the size to compare with the paper.
pub fn max_modules(data: &[u8], level: QrErrorCorrection) -> Result<usize, SymbolError> {
    // Fails for the same data as `modules`: what only fits when packed is
    // packed, and needs the largest code at most.
    modules(data, level)?;
    let version = smallest_version(Mode::Bytes, data.len(), level_index(level));
    Ok(size_of(version.unwrap_or(*VERSIONS.end())))
}

/// A finished QR code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QrCode {
    size: usize,
    dark: Vec<bool>,
}

impl QrCode {
    /// Encode `data` in the smallest version that holds it.
    pub fn new(data: &[u8], level: QrErrorCorrection) -> Result<Self, SymbolError> {
        let level = level_index(level);
        let version = version_for(data, level)?;
        let codewords = interleave(&data_codewords(data, version, level), version, level);
        let mut grid = Grid::new(version);
        grid.place(&codewords);
        Ok((0..8)
            .map(|mask| grid.masked(mask, level))
            .min_by_key(QrCode::penalty)
            .expect("there are eight masks"))
    }

    /// Modules per side, without a margin.
    pub fn size(&self) -> usize {
        self.size
    }

    /// Whether the module in column `x` and row `y` is dark. Outside the code
    /// everything is light.
    pub fn is_dark(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.dark[y * self.size + x]
    }

    /// How hard the pattern is to scan, by the rules of the standard.
    fn penalty(&self) -> usize {
        let n = self.size;
        let mut total = 0;
        for swap in [false, true] {
            let at = |line: usize, i: usize| {
                if swap {
                    self.dark[i * n + line]
                } else {
                    self.dark[line * n + i]
                }
            };
            for line in 0..n {
                let mut run = 1;
                for i in 1..=n {
                    if i < n && at(line, i) == at(line, i - 1) {
                        run += 1;
                        continue;
                    }
                    if run >= 5 {
                        total += run - 2;
                    }
                    run = 1;
                }
                // The proportions of a finder pattern next to a light area.
                let mut window = 0u16;
                for i in 0..n {
                    window = (window << 1 | u16::from(at(line, i))) & 0x7FF;
                    if i >= 10 && matches!(window, 0b000_0101_1101 | 0b101_1101_0000) {
                        total += 40;
                    }
                }
            }
        }
        for y in 1..n {
            for x in 1..n {
                let c = self.dark[y * n + x];
                if c == self.dark[y * n + x - 1]
                    && c == self.dark[(y - 1) * n + x]
                    && c == self.dark[(y - 1) * n + x - 1]
                {
                    total += 3;
                }
            }
        }
        let dark = self.dark.iter().filter(|d| **d).count();
        total + (dark * 20).abs_diff(n * n * 10) / (n * n) * 10
    }
}

/// Collects bits into bytes, highest bit first.
struct Bits {
    bytes: Vec<u8>,
    len: usize,
}

impl Bits {
    fn push(&mut self, value: u32, bits: usize) {
        for i in (0..bits).rev() {
            if self.len.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if value >> i & 1 != 0 {
                self.bytes[self.len / 8] |= 0x80 >> (self.len % 8);
            }
            self.len += 1;
        }
    }
}

/// Header, data and padding.
fn data_codewords(data: &[u8], version: usize, level: usize) -> Vec<u8> {
    let mode = Mode::of(data);
    let capacity = data_bytes(version, level);
    let mut bits = Bits {
        bytes: Vec::with_capacity(capacity),
        len: 0,
    };
    bits.push(mode.indicator(), 4);
    bits.push(data.len() as u32, mode.length_bits(version));
    match mode {
        Mode::Numeric => {
            for group in data.chunks(3) {
                let number = group.iter().fold(0, |n, b| n * 10 + u32::from(b - b'0'));
                bits.push(number, group.len() * 3 + 1);
            }
        }
        Mode::Alphanumeric => {
            let value = |b: &u8| {
                let at = ALPHANUMERIC.iter().position(|c| c == b);
                at.expect("the mode was chosen for this data") as u32
            };
            for pair in data.chunks(2) {
                match pair {
                    [a, b] => bits.push(value(a) * 45 + value(b), 11),
                    rest => rest.iter().for_each(|a| bits.push(value(a), 6)),
                }
            }
        }
        Mode::Bytes => data.iter().for_each(|b| bits.push((*b).into(), 8)),
    }
    let end = (capacity * 8 - bits.len).min(4);
    bits.push(0, end);
    let mut out = bits.bytes;
    out.extend([0xEC, 0x11].iter().cycle().take(capacity - out.len()));
    out
}

/// Split into blocks, add error correction and interleave the blocks.
fn interleave(data: &[u8], version: usize, level: usize) -> Vec<u8> {
    let count = usize::from(BLOCKS[level][version - 1]);
    let ec_len = usize::from(EC_BYTES[level][version - 1]);
    // The last blocks are one byte longer if the data does not divide evenly.
    let short_len = data.len() / count;
    let short_blocks = count - data.len() % count;
    let generator = generator(ec_len);
    let mut blocks = Vec::with_capacity(count);
    let mut rest = data;
    for i in 0..count {
        let (block, after) = rest.split_at(short_len + usize::from(i >= short_blocks));
        blocks.push((block, remainder(block, &generator)));
        rest = after;
    }
    let mut out = Vec::with_capacity(total_bytes(version));
    for i in 0..=short_len {
        out.extend(blocks.iter().filter_map(|(block, _)| block.get(i)));
    }
    for i in 0..ec_len {
        out.extend(blocks.iter().map(|(_, ec)| ec[i]));
    }
    out
}

/// Product in the field GF(2^8) with the polynomial 11D.
fn multiply(a: u8, b: u8) -> u8 {
    let mut out = 0u16;
    for i in (0..8).rev() {
        out = (out << 1) ^ ((out >> 7) * 0x11D);
        out ^= u16::from(b >> i & 1) * u16::from(a);
    }
    out as u8
}

/// Coefficients of the Reed-Solomon generator polynomial, without the
/// leading 1.
fn generator(degree: usize) -> Vec<u8> {
    let mut out = vec![0; degree];
    out[degree - 1] = 1;
    let mut root = 1;
    for _ in 0..degree {
        for i in 0..degree {
            out[i] = multiply(out[i], root) ^ out.get(i + 1).copied().unwrap_or(0);
        }
        root = multiply(root, 2);
    }
    out
}

fn remainder(data: &[u8], generator: &[u8]) -> Vec<u8> {
    let mut out = vec![0; generator.len()];
    for b in data {
        let factor = b ^ out[0];
        out.rotate_left(1);
        out[generator.len() - 1] = 0;
        for (o, g) in out.iter_mut().zip(generator) {
            *o ^= multiply(*g, factor);
        }
    }
    out
}

/// A code while it is being drawn.
struct Grid {
    size: usize,
    dark: Vec<bool>,
    /// Modules that hold no data and are not masked.
    fixed: Vec<bool>,
}

impl Grid {
    /// Everything except data and format bits.
    fn new(version: usize) -> Self {
        let size = size_of(version);
        let mut grid = Grid {
            size,
            dark: vec![false; size * size],
            fixed: vec![false; size * size],
        };
        for i in 0..size {
            grid.set(6, i, i.is_multiple_of(2));
            grid.set(i, 6, i.is_multiple_of(2));
        }
        for (cx, cy) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            grid.square(cx, cy, 4, |ring| ring != 2 && ring != 4);
        }
        let centres = alignment_centres(version);
        let last = centres.len().saturating_sub(1);
        for (i, cx) in centres.iter().enumerate() {
            for (j, cy) in centres.iter().enumerate() {
                // The finder patterns are in the other three corners.
                if ![(0, 0), (0, last), (last, 0)].contains(&(i, j)) {
                    grid.square(*cx, *cy, 2, |ring| ring != 1);
                }
            }
        }
        // Reserve the format bits; `masked` fills them in.
        grid.format(0);
        if version >= 7 {
            let mut rem = version as u32;
            for _ in 0..12 {
                rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
            }
            let bits = (version as u32) << 12 | rem;
            for i in 0..18 {
                let (a, b) = (size - 11 + i % 3, i / 3);
                grid.set(a, b, bits >> i & 1 != 0);
                grid.set(b, a, bits >> i & 1 != 0);
            }
        }
        grid
    }

    fn set(&mut self, x: usize, y: usize, dark: bool) {
        self.dark[y * self.size + x] = dark;
        self.fixed[y * self.size + x] = true;
    }

    /// Concentric squares around a centre; the part outside the code is cut.
    fn square(&mut self, cx: usize, cy: usize, radius: usize, dark: impl Fn(usize) -> bool) {
        for y in cy.saturating_sub(radius)..=(cy + radius).min(self.size - 1) {
            for x in cx.saturating_sub(radius)..=(cx + radius).min(self.size - 1) {
                self.set(x, y, dark(x.abs_diff(cx).max(y.abs_diff(cy))));
            }
        }
    }

    /// The 15 format bits, twice, and the dark module.
    fn format(&mut self, bits: u32) {
        let n = self.size;
        for i in 0..15 {
            let dark = bits >> i & 1 != 0;
            let (x, y) = match i {
                0..=5 => (8, i),
                6 => (8, 7),
                7 => (8, 8),
                8 => (7, 8),
                _ => (14 - i, 8),
            };
            self.set(x, y, dark);
            let (x, y) = if i < 8 {
                (n - 1 - i, 8)
            } else {
                (8, n - 15 + i)
            };
            self.set(x, y, dark);
        }
        self.set(8, n - 8, true);
    }

    /// Fill in the codewords in the zigzag of the standard: pairs of columns
    /// from the right, alternately upwards and downwards.
    fn place(&mut self, codewords: &[u8]) {
        let n = self.size;
        let mut bits = codewords
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| b >> i & 1 != 0));
        let mut upwards = true;
        let mut right = n - 1;
        loop {
            for step in 0..n {
                let y = if upwards { n - 1 - step } else { step };
                for x in [right, right - 1] {
                    if !self.fixed[y * n + x] {
                        // A few modules are left over in some versions.
                        self.dark[y * n + x] = bits.next().unwrap_or(false);
                    }
                }
            }
            upwards = !upwards;
            match right {
                1 => break,
                // Column 6 is a timing pattern and belongs to no pair.
                8 => right = 5,
                _ => right -= 2,
            }
        }
        debug_assert!(bits.next().is_none());
    }

    fn masked(&self, mask: u32, level: usize) -> QrCode {
        let n = self.size;
        // L, M, Q and H are 1, 0, 3 and 2 here.
        let data = [1, 0, 3, 2][level] << 3 | mask;
        let mut rem = data;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let mut out = Grid {
            size: n,
            dark: self.dark.clone(),
            fixed: self.fixed.clone(),
        };
        out.format((data << 10 | rem) ^ 0x5412);
        for y in 0..n {
            for x in 0..n {
                let invert = match mask {
                    0 => (x + y) % 2,
                    1 => y % 2,
                    2 => x % 3,
                    3 => (x + y) % 3,
                    4 => (x / 3 + y / 2) % 2,
                    5 => x * y % 2 + x * y % 3,
                    6 => (x * y % 2 + x * y % 3) % 2,
                    _ => ((x + y) % 2 + x * y % 3) % 2,
                } == 0;
                if invert && !self.fixed[y * n + x] {
                    out.dark[y * n + x] ^= true;
                }
            }
        }
        QrCode {
            size: n,
            dark: out.dark,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fuzz::Rng;

    const LEVELS: [QrErrorCorrection; 4] = [
        QrErrorCorrection::Low,
        QrErrorCorrection::Medium,
        QrErrorCorrection::Quartile,
        QrErrorCorrection::High,
    ];

    #[test]
    fn capacities_of_the_largest_version() {
        // ISO/IEC 18004, table 7, version 40.
        for (level, bytes, digits, letters) in [
            (0, 2953, 7089, 4296),
            (1, 2331, 5596, 3391),
            (2, 1663, 3993, 2420),
            (3, 1273, 3057, 1852),
        ] {
            for (c, max) in [(b'a', bytes), (b'1', digits), (b'A', letters)] {
                assert_eq!(modules(&vec![c; max], LEVELS[level]), Ok(177));
                assert!(modules(&vec![c; max + 1], LEVELS[level]).is_err());
            }
        }
        assert_eq!(modules(b"HELLO WORLD", LEVELS[2]), Ok(21));
        assert_eq!(modules(&[b'a'; 17], LEVELS[0]), Ok(21));
        assert_eq!(modules(&[b'a'; 18], LEVELS[0]), Ok(25));
        // Without packing, 18 digits need the next version too.
        assert_eq!(modules(&[b'1'; 18], LEVELS[0]), Ok(21));
        assert_eq!(max_modules(&[b'1'; 18], LEVELS[0]), Ok(25));
        assert_eq!(max_modules(&[b'a'; 18], LEVELS[0]), Ok(25));
        assert_eq!(max_modules(&[b'1'; 7089], LEVELS[0]), Ok(177));
        assert!(max_modules(&[b'1'; 7090], LEVELS[0]).is_err());
    }

    #[test]
    fn codewords_of_a_known_example() {
        // HELLO WORLD in version 1-M, the usual worked example.
        let data = data_codewords(b"HELLO WORLD", 1, 1);
        assert_eq!(
            data,
            [32, 91, 11, 120, 209, 114, 220, 77, 67, 64, 236, 17, 236, 17, 236, 17]
        );
        assert_eq!(
            interleave(&data, 1, 1)[16..],
            [196, 35, 39, 119, 235, 215, 231, 226, 93, 23]
        );
    }

    #[test]
    fn alignment_patterns() {
        assert_eq!(alignment_centres(2), [6, 18]);
        assert_eq!(alignment_centres(7), [6, 22, 38]);
        assert_eq!(alignment_centres(16), [6, 26, 50, 74]);
        assert_eq!(alignment_centres(19), [6, 30, 58, 86]);
        assert_eq!(alignment_centres(32), [6, 34, 60, 86, 112, 138]);
        assert_eq!(alignment_centres(40), [6, 30, 58, 86, 114, 142, 170]);
    }

    /// Undo mask, zigzag and interleaving, and compare with the input.
    fn read_back(code: &QrCode, level: usize) -> Vec<u8> {
        let version = (code.size() - 17) / 4;
        let grid = Grid::new(version);
        let n = code.size();
        let format = (0..15).fold(0u32, |bits, i| {
            let (x, y) = match i {
                0..=7 => (n - 1 - i, 8),
                _ => (8, n - 15 + i),
            };
            bits | u32::from(code.is_dark(x, y)) << i
        }) ^ 0x5412;
        assert_eq!(format >> 13, [1, 0, 3, 2][level]);
        // Masking twice gives the unmasked modules.
        let unmasked = Grid {
            size: n,
            dark: code.dark.clone(),
            fixed: grid.fixed.clone(),
        }
        .masked(format >> 10 & 7, level);
        let mut bits = Bits {
            bytes: Vec::new(),
            len: 0,
        };
        let mut upwards = true;
        for right in (1..n)
            .rev()
            .step_by(2)
            .map(|r| if r <= 6 { r - 1 } else { r })
        {
            for step in 0..n {
                let y = if upwards { n - 1 - step } else { step };
                for x in [right, right - 1] {
                    if !grid.fixed[y * n + x] {
                        bits.push(u32::from(unmasked.is_dark(x, y)), 1);
                    }
                }
            }
            upwards = !upwards;
        }
        bits.bytes.truncate(total_bytes(version));
        bits.bytes
    }

    #[test]
    fn every_version_and_level_holds_its_codewords() {
        let mut rng = Rng::new(0x5EED_0004);
        for (level, correction) in LEVELS.into_iter().enumerate() {
            for version in VERSIONS {
                let len = data_bytes(version, level) - 3;
                let data: Vec<u8> = (0..len).map(|_| rng.byte() | 0x80).collect();
                let code = QrCode::new(&data, correction).unwrap();
                assert_eq!(code.size(), size_of(version));
                let want = interleave(&data_codewords(&data, version, level), version, level);
                assert_eq!(read_back(&code, level), want, "version {version}");
            }
        }
    }

    #[test]
    fn drawn_codes_are_the_ones_a_reader_was_tried_on() {
        // ZXing (zxing-cpp 3.2.2) read each of these codes back with the right
        // text and level. The versions cover all sizes of the length field.
        // If this fails after a wanted change, for example of the choice of
        // the mask, try a reader again before changing the number.
        let lengths: Vec<usize> = (1..=7089).collect();
        let mut fingerprint = 0xCBF2_9CE4_8422_2325u64;
        for level in LEVELS {
            for letters in [&b"0123456789"[..], b"A0B1 $%*+-./:", b"abcdefg"] {
                for version in [1, 2, 7, 10, 27, 40] {
                    let text = |len| -> Vec<u8> {
                        let letters = letters.iter().cycle();
                        letters.copied().take(len).collect()
                    };
                    // The shortest text for this version.
                    let shortest = lengths.partition_point(|len| {
                        modules(&text(*len), level).is_ok_and(|n| n < size_of(version))
                    });
                    let code = QrCode::new(&text(lengths[shortest]), level).unwrap();
                    assert_eq!(code.size(), size_of(version));
                    for dark in &code.dark {
                        fingerprint =
                            (fingerprint ^ u64::from(*dark)).wrapping_mul(0x100_0000_01B3);
                    }
                }
            }
        }
        assert_eq!(fingerprint, 0x90D5_387F_3D84_61C5);
    }

    #[test]
    fn error_correction_bytes_complete_each_block() {
        // Data and check bytes together are a multiple of the generator.
        let mut rng = Rng::new(0x5EED_0005);
        for degree in [7, 10, 13, 17, 22, 30] {
            let generator = generator(degree);
            let mut block: Vec<u8> = (0..40).map(|_| rng.byte()).collect();
            block.extend(remainder(&block, &generator));
            assert!(remainder(&block, &generator).iter().all(|b| *b == 0));
        }
    }
}
