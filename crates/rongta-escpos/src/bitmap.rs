//! A black and white picture in the dot layout of `GS v 0`.

use crate::EscPosError;

/// Rows of dots, the leftmost dot in the high bit of the first byte, 1 is
/// black. Each row starts at a new byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bitmap {
    width: u16,
    data: Vec<u8>,
}

impl Bitmap {
    /// A picture `width_dots` wide. `data` holds whole rows of
    /// `width_dots / 8` bytes, rounded up; no rows at all are allowed. Bits
    /// that fill up the last byte of a row are cleared.
    pub fn new(width_dots: u16, mut data: Vec<u8>) -> Result<Self, EscPosError> {
        let stride = usize::from(width_dots).div_ceil(8);
        if stride == 0 {
            return Err(EscPosError::Empty {
                what: "picture width",
            });
        }
        if !data.len().is_multiple_of(stride) {
            return Err(EscPosError::LengthMismatch {
                what: "picture data (whole rows)",
                expected: data.len().next_multiple_of(stride),
                actual: data.len(),
            });
        }
        let filler = u32::from(width_dots) % 8;
        if filler != 0 {
            for last in data.iter_mut().skip(stride - 1).step_by(stride) {
                *last &= !(0xFF >> filler);
            }
        }
        Ok(Bitmap {
            width: width_dots,
            data,
        })
    }

    /// Convert the layout of stored logos (`FS q`, `GS *`): columns from left
    /// to right, the top dot in the high bit, `height_units` bytes each.
    pub(crate) fn from_columns(width_units: u16, height_units: u16, data: &[u8]) -> Option<Self> {
        let width = width_units.checked_mul(8)?;
        let (stride, column_len) = (usize::from(width_units), usize::from(height_units));
        if column_len == 0 {
            return None;
        }
        let mut out = vec![0; stride.checked_mul(column_len)?.checked_mul(8)?];
        for (x, column) in data
            .chunks_exact(column_len)
            .take(usize::from(width))
            .enumerate()
        {
            for (y, byte) in column.iter().enumerate().filter(|(_, b)| **b != 0) {
                for bit in 0..8 {
                    if byte & (0x80 >> bit) != 0 {
                        out[(y * 8 + bit) * stride + x / 8] |= 0x80 >> (x % 8);
                    }
                }
            }
        }
        Bitmap::new(width, out).ok()
    }

    /// Width in dots.
    pub fn width(&self) -> usize {
        self.width.into()
    }

    /// Bytes per row, the width of `GS v 0`.
    pub fn stride(&self) -> usize {
        self.width().div_ceil(8)
    }

    /// Number of rows.
    pub fn height(&self) -> usize {
        self.data.len() / self.stride()
    }

    /// All rows.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Whether a dot is black. Outside the picture everything is white.
    pub fn is_black(&self, x: usize, y: usize) -> bool {
        x < self.width()
            && y < self.height()
            && self.data[y * self.stride() + x / 8] & (0x80 >> (x % 8)) != 0
    }

    /// The picture as a binary PBM file (`P4`), which most image viewers and
    /// converters read.
    pub fn to_pbm(&self) -> Vec<u8> {
        let mut out = format!("P4\n{} {}\n", self.width, self.height()).into_bytes();
        out.extend_from_slice(&self.data);
        out
    }

    /// Append white rows until there are `rows`.
    pub(crate) fn grow(&mut self, rows: usize) {
        let len = rows * self.stride();
        if len > self.data.len() {
            self.data.resize(len, 0);
        }
    }

    /// Set a dot. Dots outside are ignored.
    pub(crate) fn set(&mut self, x: usize, y: usize) {
        if x < self.width() {
            let at = y * self.stride() + x / 8;
            if let Some(b) = self.data.get_mut(at) {
                *b |= 0x80 >> (x % 8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NvLogo;

    #[test]
    fn dots_and_rows() {
        let b = Bitmap::new(12, vec![0x80, 0x10, 0x00, 0x0F]).unwrap();
        assert_eq!((b.width(), b.stride(), b.height()), (12, 2, 2));
        assert!(b.is_black(0, 0) && b.is_black(11, 0) && !b.is_black(1, 0));
        // The padding bits of the last byte are not part of the picture.
        assert!(!b.is_black(12, 1) && !b.is_black(0, 2));
        assert!(!b.is_black(0, usize::MAX) && !b.is_black(usize::MAX, 0));
        assert_eq!(b.to_pbm(), b"P4\n12 2\n\x80\x10\x00\x00");
        assert!(Bitmap::new(0, vec![]).is_err());
        assert!(Bitmap::new(12, vec![0; 3]).is_err());
        assert_eq!(Bitmap::new(12, vec![]).unwrap().height(), 0);
    }

    #[test]
    fn stored_logos_convert_back() {
        let rows: Vec<u8> = (0..48).map(|i| (i * 37) as u8).collect();
        let logo = NvLogo::from_raster(3, &rows).unwrap();
        let command = crate::nv_logo_define(&[logo]).unwrap();
        let back = Bitmap::from_columns(3, 2, &command[7..]).unwrap();
        assert_eq!(back.data(), rows);
    }
}
