//! UTF-16 helpers for the spooler APIs.
//!
//! The `Enum*` functions of the spooler fill a caller-supplied buffer with an
//! array of structures followed by the strings they point to. These helpers
//! read such strings without trusting the pointers: a string is only read if
//! it starts inside the buffer, and the scan for its terminator stops at the
//! end of the buffer. Everything here is safe code and host-testable.

/// Encode `s` as a NUL-terminated UTF-16 string.
pub fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Encode `items` as a `REG_MULTI_SZ`-style list (each item NUL-terminated,
/// then an extra NUL).
pub fn multi_sz(items: &[String]) -> Vec<u16> {
    let mut out = Vec::new();
    for item in items {
        out.extend(item.encode_utf16());
        out.push(0);
    }
    out.push(0);
    out
}

/// The NUL-terminated UTF-16 string at `ptr`, which must point into `buf`.
///
/// Returns `None` for a null pointer, a pointer outside `buf`, a pointer that
/// is not 2-byte aligned relative to `buf`, or a string that has no
/// terminator before the end of `buf`.
pub fn wide_in_buffer(buf: &[u8], ptr: *const u16) -> Option<Vec<u16>> {
    if ptr.is_null() {
        return None;
    }
    let offset = (ptr as usize).checked_sub(buf.as_ptr() as usize)?;
    if offset >= buf.len() || !offset.is_multiple_of(2) {
        return None;
    }
    let mut units = Vec::new();
    for pair in buf[offset..].as_chunks::<2>().0 {
        let unit = u16::from_ne_bytes(*pair);
        if unit == 0 {
            return Some(units);
        }
        units.push(unit);
    }
    None
}

/// [`wide_in_buffer`] converted to a `String` (invalid UTF-16 is replaced).
pub fn string_in_buffer(buf: &[u8], ptr: *const u16) -> Option<String> {
    wide_in_buffer(buf, ptr).map(|units| String::from_utf16_lossy(&units))
}

/// Exact (case-sensitive, full-length) comparison of UTF-16 units with `s`.
pub fn wide_eq(units: &[u16], s: &str) -> bool {
    units.iter().copied().eq(s.encode_utf16())
}

/// The USB monitor defaults to USB only when the base name is missing.
#[cfg(any(windows, test))]
pub(crate) fn is_usb_base_name(value: Option<&[u16]>) -> bool {
    value.is_none_or(|units| {
        wide_eq(
            units.strip_suffix(&[0]).unwrap_or(units),
            rongta_usb::USB_PORT_BASE,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_base_name_accepts_the_default_and_one_optional_terminator() {
        assert!(is_usb_base_name(None));
        assert!(is_usb_base_name(Some(&to_wide("USB"))));
        let bare: Vec<u16> = "USB".encode_utf16().collect();
        assert!(is_usb_base_name(Some(&bare)));
        for invalid in ["", "usb", "DOT", "USBX", "USB\0X", "USB\0"] {
            assert!(!is_usb_base_name(Some(&to_wide(invalid))));
        }
    }

    fn bytes_of(units: &[u16]) -> Vec<u8> {
        units.iter().flat_map(|u| u.to_ne_bytes()).collect()
    }

    #[test]
    fn exact_comparison_rejects_prefixes_and_longer_names() {
        let ours = "RongtaUSB Printer Monitor";
        let name: Vec<u16> = ours.encode_utf16().collect();
        assert!(wide_eq(&name, ours));
        assert!(!wide_eq(&name[..6], ours));
        assert!(!wide_eq(&[], ours));
        let long: Vec<u16> = "Microsoft Shared Fax Monitor".encode_utf16().collect();
        assert!(!wide_eq(&long, ours));
        let longer: Vec<u16> = format!("{ours}X").encode_utf16().collect();
        assert!(!wide_eq(&longer, ours));
        let lower: Vec<u16> = ours.to_lowercase().encode_utf16().collect();
        assert!(!wide_eq(&lower, ours));
    }

    #[test]
    fn reads_strings_only_inside_the_buffer() {
        let buf = bytes_of(&[0x41, 0x42, 0, 0x43, 0]);
        let base = buf.as_ptr() as *const u16;
        assert_eq!(string_in_buffer(&buf, base).unwrap(), "AB");
        let second = buf.as_ptr().wrapping_add(6) as *const u16;
        assert_eq!(string_in_buffer(&buf, second).unwrap(), "C");
        assert!(wide_in_buffer(&buf, std::ptr::null()).is_none());
        let odd = buf.as_ptr().wrapping_add(1) as *const u16;
        assert!(wide_in_buffer(&buf, odd).is_none());
        let outside = buf.as_ptr().wrapping_add(buf.len()) as *const u16;
        assert!(wide_in_buffer(&buf, outside).is_none());
        let before = buf.as_ptr().wrapping_sub(2) as *const u16;
        assert!(wide_in_buffer(&buf, before).is_none());
    }

    #[test]
    fn unterminated_strings_are_rejected() {
        let buf = bytes_of(&[0x41, 0x42]);
        assert!(wide_in_buffer(&buf, buf.as_ptr() as *const u16).is_none());
        let odd_len = vec![0x41u8, 0, 0x42];
        assert!(wide_in_buffer(&odd_len, odd_len.as_ptr() as *const u16).is_none());
    }

    #[test]
    fn multi_sz_is_double_terminated() {
        assert_eq!(
            multi_sz(&["A".into(), "BC".into()]),
            vec![65, 0, 66, 67, 0, 0]
        );
        assert_eq!(multi_sz(&[]), vec![0]);
        assert_eq!(to_wide("A"), vec![65, 0]);
    }
}
