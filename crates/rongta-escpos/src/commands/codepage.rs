//! Text in the printer's single-byte code pages.
//!
//! Only pages whose `ESC t` number is the same in Rongta's RP80 command set,
//! in Rongta's PrinterTool and in the common ESC/POS numbering are used.
//! Cyrillic and Greek are left out for that reason: Rongta gives 7 to CP866
//! and 17 to Windows-1253, others give 17 to CP866 and 7 to a Greek page, and
//! which of them the RP332 follows has not been checked.

use crate::{ESC, FS};

/// One code page: its `ESC t` number and the characters 0x80..=0xFF in order.
/// `\0` marks a position without a character.
struct CodePage {
    number: u8,
    high: &'static str,
}

impl CodePage {
    /// The byte that prints the non-ASCII character `c`.
    fn byte(&self, c: char) -> Option<u8> {
        let index = self.high.chars().position(|h| h == c)?;
        u8::try_from(0x80 + index).ok()
    }
}

/// The pages in order of preference.
static PAGES: [CodePage; 4] = [
    // PC858: Western European with the euro sign.
    CodePage {
        number: 19,
        high: "\
            ÇüéâäàåçêëèïîìÄÅ\
            ÉæÆôöòûùÿÖÜø£Ø×ƒ\
            áíóúñÑªº¿®¬½¼¡«»\
            ░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐\
            └┴┬├─┼ãÃ╚╔╩╦╠═╬¤\
            ðÐÊËÈ€ÍÎÏ┘┌█▄¦Ì▀\
            ÓßÔÒõÕµþÞÚÛÙýÝ¯´\
            \u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}",
    },
    // Windows-1252: adds typographic quotes and dashes.
    CodePage {
        number: 16,
        high: "\
            €\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\
            \0‘’“”•–—˜™š›œ\0žŸ\
            \u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯\
            °±²³´µ¶·¸¹º»¼½¾¿\
            ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
            ÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞß\
            àáâãäåæçèéêëìíîï\
            ðñòóôõö÷øùúûüýþÿ",
    },
    // PC852: Central European.
    CodePage {
        number: 18,
        high: "\
            ÇüéâäůćçłëŐőîŹÄĆ\
            ÉĹĺôöĽľŚśÖÜŤťŁ×č\
            áíóúĄąŽžĘę¬źČş«»\
            ░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐\
            └┴┬├─┼Ăă╚╔╩╦╠═╬¤\
            đĐĎËďŇÍÎě┘┌█▄ŢŮ▀\
            ÓßÔŃńňŠšŔÚŕŰýÝţ´\
            \u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}",
    },
    // PC437: line drawing and mathematical signs.
    CodePage {
        number: 0,
        high: "\
            ÇüéâäàåçêëèïîìÄÅ\
            ÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
            áíóúñÑªº¿⌐¬½¼¡«»\
            ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
            └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
            ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
            αßΓπΣσµτΦΘΩδ∞φε∩\
            ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
    },
];

/// Encode `text`, with the commands that select its code pages. Pure ASCII
/// needs none and is returned unchanged. The error is the first character
/// that no page has.
pub(super) fn encode(text: &str) -> Result<Vec<u8>, char> {
    if text.is_ascii() {
        return Ok(text.as_bytes().to_vec());
    }
    let mut out = Vec::with_capacity(text.len() + 5);
    // In Chinese mode the printer takes a high byte and the next one as one
    // character.
    out.extend_from_slice(&[FS, b'.']);
    // One page for the whole text if there is one, else change on demand.
    let whole = PAGES
        .iter()
        .find(|page| text.chars().all(|c| c.is_ascii() || page.byte(c).is_some()));
    let mut current: Option<&CodePage> = None;
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c as u8);
            continue;
        }
        let known = current.and_then(|page| page.byte(c));
        let byte = match known {
            Some(byte) => byte,
            None => {
                let (page, byte) = whole
                    .iter()
                    .copied()
                    .chain(&PAGES)
                    .find_map(|page| page.byte(c).map(|byte| (page, byte)))
                    .ok_or(c)?;
                out.extend_from_slice(&[ESC, b't', page.number]);
                current = Some(page);
                byte
            }
        };
        out.push(byte);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_128_positions() {
        for page in &PAGES {
            assert_eq!(page.high.chars().count(), 128, "page {}", page.number);
            assert!(page.high.chars().all(|c| c == '\0' || !c.is_ascii()));
        }
    }

    #[test]
    fn ascii_is_unchanged() {
        assert_eq!(encode("Total: 5.00\n").unwrap(), b"Total: 5.00\n");
        assert_eq!(encode("").unwrap(), b"");
    }

    #[test]
    fn western_text_uses_pc858() {
        // "Café €5": é is 0x82 and the euro sign 0xD5 in PC858.
        assert_eq!(
            encode("Café €5").unwrap(),
            [0x1C, 0x2E, b'C', b'a', b'f', 0x1B, 0x74, 19, 0x82, b' ', 0xD5, b'5']
        );
    }

    #[test]
    fn other_pages_are_used_when_needed() {
        // Typographic quotes exist only in Windows-1252, also next to é.
        assert_eq!(
            encode("“é”").unwrap(),
            [0x1C, 0x2E, 0x1B, 0x74, 16, 0x93, 0xE9, 0x94]
        );
        assert_eq!(
            encode("Łódź").unwrap(),
            [0x1C, 0x2E, 0x1B, 0x74, 18, 0x9D, 0xA2, b'd', 0xAB]
        );
        assert_eq!(encode("≤").unwrap(), [0x1C, 0x2E, 0x1B, 0x74, 0, 0xF3]);
    }

    #[test]
    fn the_page_changes_within_a_text_that_needs_two() {
        // ø is not in PC852 and Ł only there.
        assert_eq!(
            encode("øŁé").unwrap(),
            [0x1C, 0x2E, 0x1B, 0x74, 19, 0x9B, 0x1B, 0x74, 18, 0x9D, 0x82]
        );
    }

    #[test]
    fn the_first_unknown_character_is_reported() {
        assert_eq!(encode("é Ж 中").unwrap_err(), 'Ж');
        assert_eq!(encode("\u{fffd}").unwrap_err(), '\u{fffd}');
    }
}
