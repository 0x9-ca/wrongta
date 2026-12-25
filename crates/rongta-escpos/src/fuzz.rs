//! Random input for tests. The generator is seeded, so a failure repeats.

use crate::{DLE, ESC, FS, GS};

/// xorshift64*: small, fast and good enough to vary test data.
pub(crate) struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// A number from 0 to `n - 1`.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }

    pub fn byte(&mut self) -> u8 {
        (self.next() >> 32) as u8
    }

    pub fn pick<'a, T: ?Sized>(&mut self, from: &[&'a T]) -> &'a T {
        from[self.below(from.len())]
    }
}

/// Up to `max` bytes that look like printer data often enough to reach the
/// inside of the parsers: introducers with likely letters and small numbers
/// between runs of random bytes and text.
pub(crate) fn escpos(rng: &mut Rng, max: usize) -> Vec<u8> {
    const LETTERS: &[u8] = b"@!$%&*-23456789=?BCDEFGHIJKLMPQRSTUVWZ\\^abcdefghikmpqrstuvwxz{(:;/ \x04\x05\x14\x1B\x1F\x0C\x77\x73\x69";
    let len = rng.below(max + 1);
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        match rng.below(10) {
            0..=4 => {
                out.push([ESC, GS, GS, FS, DLE, 0x1F, 0x12][rng.below(7)]);
                out.push(LETTERS[rng.below(LETTERS.len())]);
                for _ in 0..rng.below(8) {
                    let small = rng.below(4) as u8;
                    let choices = [
                        small,
                        small,
                        b'0' + small,
                        48 + rng.below(35) as u8,
                        rng.byte(),
                    ];
                    out.push(choices[rng.below(choices.len())]);
                }
            }
            5 | 6 => out.extend_from_slice(rng.pick(&[
                &b"Hello, world 12345"[..],
                b"\n",
                b"\t",
                b"\r\n",
                b"4006381333931",
                b"{B123",
                b"\0",
            ])),
            7 => out.extend_from_slice(rng.pick(&[
                &b"\x1Dv0\0\x02\0\x03\0abcdef"[..],
                b"\x1B*\x21\x02\0abcdef",
                b"\x1Dk\x49\x05{B123",
                b"\x1Dk\x0212345678901\0",
                b"\x1D(k\x06\x001P0abc\x1D(k\x03\x001Q0",
                b"\x1D!\x77",
                b"\x1BJ\xFF",
                b"\x1C&",
                b"\x1Cp\x01\0",
                b"\x1Cq\x01\x01\0\x01\0abcdefgh",
                b"\x1DW\x10\0",
            ])),
            _ => {
                for _ in 0..rng.below(12) {
                    out.push(rng.byte());
                }
            }
        }
    }
    out.truncate(len);
    out
}
