//! Code pages: turn Unicode text into the bytes a receipt printer expects.
//!
//! The printer has no Unicode. `ESC t n` selects one table of 128 characters
//! for the bytes `80..FF`, the bytes `20..7E` are ASCII in every table. Text
//! sent as UTF-8 prints as wrong characters, or as Chinese ones while the
//! printer is in Chinese mode (`FS &`), where two bytes from `80` up form one
//! character. Text with such bytes is therefore always introduced by `FS .`
//! (leave Chinese mode) and `ESC t n`.
//!
//! # Page numbers
//!
//! The numbers of `ESC t` are not the same for every maker. The ones used here
//! are Rongta's: the `ESC t` table of the "RP80 Command Set"
//! (www.rongtatech.com) and the code page list of Rongta's PrinterTool agree
//! on all of them. The least certain are 6 and 7, which that table has but
//! the range of `n` above it leaves out.
//!
//! | n | table | | n | table |
//! |---|-------|-|---|-------|
//! | 0 | PC437 | | 7 | PC866 (Cyrillic) |
//! | 1 | Katakana | | 16 | WPC1252 (Latin 1) |
//! | 2 | PC850 | | 17 | WPC1253 (Greek) |
//! | 3 | PC860 | | 18 | PC852 (Latin 2) |
//! | 4 | PC863 | | 19 | PC858 (PC850 with the euro sign) |
//! | 5 | PC865 | | 6 | WPC1251 (Cyrillic) |
//!
//! Epson uses 17 for PC866. The queue setting `code_page` follows that
//! numbering in its label "PC866 (Cyrillic #2)" for 17, which Rongta's
//! tables contradict: they give Greek for 17 and PC866 for 7. The label is
//! part of the installed driver file and cannot change without a new driver,
//! so use [`CodePage::from_number`] to name a page, not that label. The same
//! list offers 255 as "User defined", which PrinterTool names Chinese; it has
//! no table here.
//!
//! No page has been checked on paper by this project. The code page sheet
//! prints every table with its number for that purpose.
//!
//! The tables were generated from Python's codecs (`cp437`, `cp1252` and so
//! on), which follow the mapping files published by the Unicode Consortium.
//! A test pins a checksum of each. The Katakana page holds the half-width
//! forms of JIS X 0201 at `A1..DF`; its other upper bytes are not documented
//! alike everywhere and are left out.

use std::fmt;

use crate::{ESC, FS};

/// A character table of the printer, selected with `ESC t n`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodePage {
    /// 0: the table every ESC/POS printer starts with.
    Pc437,
    /// 1: half-width Katakana.
    Katakana,
    /// 2: Western Europe.
    Pc850,
    /// 3: Portuguese.
    Pc860,
    /// 4: Canadian French.
    Pc863,
    /// 5: Nordic.
    Pc865,
    /// 6: Cyrillic (Windows).
    Wpc1251,
    /// 7: Cyrillic (DOS).
    Pc866,
    /// 16: Western Europe (Windows), with the euro sign.
    Wpc1252,
    /// 17: Greek (Windows).
    Wpc1253,
    /// 18: Central Europe.
    Pc852,
    /// 19: PC850 with the euro sign.
    Pc858,
}

impl CodePage {
    /// Every page, in the order of its number.
    pub const ALL: [CodePage; 12] = [
        CodePage::Pc437,
        CodePage::Katakana,
        CodePage::Pc850,
        CodePage::Pc860,
        CodePage::Pc863,
        CodePage::Pc865,
        CodePage::Wpc1251,
        CodePage::Pc866,
        CodePage::Wpc1252,
        CodePage::Wpc1253,
        CodePage::Pc852,
        CodePage::Pc858,
    ];

    /// The order in which the automatic choice tries the pages. PC437 comes
    /// first because it is the page every ESC/POS printer has; it covers
    /// most Western European text. The two pages with the euro sign follow.
    const PREFERENCE: [CodePage; 12] = [
        CodePage::Pc437,
        CodePage::Pc858,
        CodePage::Wpc1252,
        CodePage::Pc852,
        CodePage::Pc866,
        CodePage::Wpc1251,
        CodePage::Wpc1253,
        CodePage::Pc850,
        CodePage::Pc865,
        CodePage::Pc860,
        CodePage::Pc863,
        CodePage::Katakana,
    ];

    /// `n` of `ESC t n`, in Rongta's numbering.
    pub const fn number(self) -> u8 {
        match self {
            CodePage::Pc437 => 0,
            CodePage::Katakana => 1,
            CodePage::Pc850 => 2,
            CodePage::Pc860 => 3,
            CodePage::Pc863 => 4,
            CodePage::Pc865 => 5,
            CodePage::Wpc1251 => 6,
            CodePage::Pc866 => 7,
            CodePage::Wpc1252 => 16,
            CodePage::Wpc1253 => 17,
            CodePage::Pc852 => 18,
            CodePage::Pc858 => 19,
        }
    }

    /// The page with this number, if it has a table here.
    pub fn from_number(number: u8) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.number() == number)
    }

    /// Short name, for example `PC858`.
    pub const fn name(self) -> &'static str {
        match self {
            CodePage::Pc437 => "PC437",
            CodePage::Katakana => "Katakana",
            CodePage::Pc850 => "PC850",
            CodePage::Pc860 => "PC860",
            CodePage::Pc863 => "PC863",
            CodePage::Pc865 => "PC865",
            CodePage::Wpc1251 => "WPC1251",
            CodePage::Pc866 => "PC866",
            CodePage::Wpc1252 => "WPC1252",
            CodePage::Wpc1253 => "WPC1253",
            CodePage::Pc852 => "PC852",
            CodePage::Pc858 => "PC858",
        }
    }

    /// What the page is for, in a few words.
    pub const fn description(self) -> &'static str {
        match self {
            CodePage::Pc437 => "US and Western Europe",
            CodePage::Katakana => "half-width Katakana",
            CodePage::Pc850 => "Western Europe",
            CodePage::Pc860 => "Portuguese",
            CodePage::Pc863 => "Canadian French",
            CodePage::Pc865 => "Nordic",
            CodePage::Wpc1251 => "Cyrillic, Windows",
            CodePage::Pc866 => "Cyrillic, DOS",
            CodePage::Wpc1252 => "Western Europe with euro, Windows",
            CodePage::Wpc1253 => "Greek, Windows",
            CodePage::Pc852 => "Central Europe",
            CodePage::Pc858 => "Western Europe with euro",
        }
    }

    /// Find a page by name, ignoring case: `PC858`, `cp858`, `858`,
    /// `windows-1252`, `wpc1252`, `katakana`. `ESC t` numbers are not
    /// accepted here, because `7` and `866` would then name the same page in
    /// two ways; use [`CodePage::from_number`] for them.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        let digits = ["windows-", "wpc", "pc", "cp", ""]
            .into_iter()
            .find_map(|prefix| name.strip_prefix(prefix))?;
        Self::ALL.into_iter().find(|p| {
            let own = p.name().to_ascii_lowercase();
            own == name || (digits.len() >= 3 && own.trim_start_matches(['w', 'p', 'c']) == digits)
        })
    }

    fn table(self) -> &'static [char; 128] {
        match self {
            CodePage::Pc437 => &PC437,
            CodePage::Katakana => &KATAKANA,
            CodePage::Pc850 => &PC850,
            CodePage::Pc860 => &PC860,
            CodePage::Pc863 => &PC863,
            CodePage::Pc865 => &PC865,
            CodePage::Wpc1251 => &WPC1251,
            CodePage::Pc866 => &PC866,
            CodePage::Wpc1252 => &WPC1252,
            CodePage::Wpc1253 => &WPC1253,
            CodePage::Pc852 => &PC852,
            CodePage::Pc858 => &PC858,
        }
    }

    /// `FS . ESC t n`: leave Chinese mode and select this page.
    pub const fn select(self) -> [u8; 5] {
        [FS, b'.', ESC, b't', self.number()]
    }

    /// The character a byte prints on this page. `None` for control codes
    /// and for bytes the page leaves undefined.
    pub fn decode_byte(self, byte: u8) -> Option<char> {
        match byte {
            0x20..=0x7E => Some(char::from(byte)),
            0x80.. => match self.table()[usize::from(byte - 0x80)] {
                '\0' => None,
                c => Some(c),
            },
            _ => None,
        }
    }

    /// The byte that prints `c` on this page. Control characters have none.
    pub fn encode_char(self, c: char) -> Option<u8> {
        if c.is_ascii_control() {
            return None;
        }
        let find = |c: char| {
            let at = self.table().iter().position(|t| *t == c)?;
            u8::try_from(at + 0x80).ok()
        };
        find(c)
            .or_else(|| plain_byte(c))
            .or_else(|| find(cedilla_form(c)?))
    }

    /// Encode text for this page. Line feeds and tabs are kept, `CR LF`
    /// becomes `LF`. Every other control character counts as not printable,
    /// so text from outside can never carry a printer command.
    pub fn encode(self, text: &str) -> Encoded {
        let mut out = Encoded {
            page: self,
            bytes: Vec::with_capacity(text.len()),
            missing: Vec::new(),
        };
        for c in without_cr(text) {
            match plain_byte(c).or_else(|| self.encode_char(c)) {
                Some(b) => out.bytes.push(b),
                None => {
                    out.bytes.push(REPLACEMENT);
                    note_missing(&mut out.missing, c);
                }
            }
        }
        out
    }

    /// The text that `bytes` print on this page. Line feeds and tabs are
    /// kept, undefined bytes and other control codes become U+FFFD.
    pub fn decode(self, bytes: &[u8]) -> String {
        bytes
            .iter()
            .map(|&b| match b {
                b'\n' | b'\t' => char::from(b),
                _ => self.decode_byte(b).unwrap_or(char::REPLACEMENT_CHARACTER),
            })
            .collect()
    }
}

impl fmt::Display for CodePage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.description())
    }
}

/// Printed in place of a character the page does not have.
const REPLACEMENT: u8 = b'?';

/// Result of [`CodePage::encode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Encoded {
    pub page: CodePage,
    /// The text for `page`, without the commands that select it. Characters
    /// listed in `missing` are `?` here.
    pub bytes: Vec<u8>,
    /// Characters the page cannot print, each once, in order of appearance.
    pub missing: Vec<char>,
}

impl Encoded {
    /// The bytes to send: `FS .`, `ESC t n`, then the text.
    pub fn to_escpos(&self) -> Vec<u8> {
        let mut out = self.page.select().to_vec();
        out.extend_from_slice(&self.bytes);
        out
    }

    /// The bytes to send, or the characters that cannot be printed.
    pub fn complete(&self) -> Result<Vec<u8>, Unprintable> {
        if self.missing.is_empty() {
            Ok(self.to_escpos())
        } else {
            Err(Unprintable {
                chars: self.missing.clone(),
            })
        }
    }
}

/// Text contains characters that no selected code page can print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unprintable {
    /// Each character once, in order of appearance.
    pub chars: Vec<char>,
}

impl fmt::Display for Unprintable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const SHOWN: usize = 8;
        f.write_str("the printer has no character for ")?;
        for (i, c) in self.chars.iter().take(SHOWN).enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            if c.is_control() {
                write!(f, "control code U+{:04X}", u32::from(*c))?;
            } else {
                write!(f, "{c} (U+{:04X})", u32::from(*c))?;
            }
        }
        if self.chars.len() > SHOWN {
            write!(f, " and {} more", self.chars.len() - SHOWN)?;
        }
        Ok(())
    }
}

impl std::error::Error for Unprintable {}

/// The first page that can print the whole text, or `None` when no single
/// page can. [`TextEncoder`] prints such text by changing pages in between.
pub fn choose_page(text: &str) -> Option<CodePage> {
    CodePage::PREFERENCE
        .into_iter()
        .find(|p| without_cr(text).all(|c| plain_byte(c).is_some() || p.encode_char(c).is_some()))
}

/// Encode text with automatically chosen pages, ready to send.
///
/// Pure ASCII text is returned unchanged: it prints the same on every page
/// and in Chinese mode. Any other text starts with `FS .` and `ESC t n`, and
/// changes the page again where no single page holds all of it.
pub fn encode_text(text: &str) -> Result<Vec<u8>, Unprintable> {
    let mut out = Vec::with_capacity(text.len() + 5);
    let missing = TextEncoder::new(choose_page(text)).push(&mut out, text);
    if missing.is_empty() {
        Ok(out)
    } else {
        Err(Unprintable { chars: missing })
    }
}

/// Encodes several pieces of text for one print job and sends the page
/// selection only when it changes.
#[derive(Debug, Clone, Default)]
pub struct TextEncoder {
    preferred: Option<CodePage>,
    current: Option<CodePage>,
    fixed: bool,
}

impl TextEncoder {
    /// Choose pages automatically and try `preferred` first.
    pub fn new(preferred: Option<CodePage>) -> Self {
        TextEncoder {
            preferred,
            ..Self::default()
        }
    }

    /// Use only `page`.
    pub fn fixed(page: CodePage) -> Self {
        TextEncoder {
            preferred: Some(page),
            current: None,
            fixed: true,
        }
    }

    /// Append `text` to `out`, with `FS .` and `ESC t n` wherever a character
    /// from `80` up needs a page that is not selected yet. Returns the
    /// characters that cannot be printed, which are `?` in the output.
    ///
    /// After `ESC @` or a page change made by other bytes, call
    /// [`TextEncoder::forget_page`] first.
    pub fn push(&mut self, out: &mut Vec<u8>, text: &str) -> Vec<char> {
        let mut missing = Vec::new();
        let mut rest = without_cr(text);
        loop {
            let here = rest.clone();
            let Some(c) = rest.next() else { break };
            if let Some(b) = plain_byte(c) {
                out.push(b);
                continue;
            }
            let byte = match self.current.and_then(|p| p.encode_char(c)) {
                Some(b) => Some(b),
                None => self.page_for(here).and_then(|page| {
                    let b = page.encode_char(c)?;
                    out.extend_from_slice(&page.select());
                    self.current = Some(page);
                    Some(b)
                }),
            };
            match byte {
                Some(b) => out.push(b),
                None => {
                    out.push(REPLACEMENT);
                    note_missing(&mut missing, c);
                }
            }
        }
        missing
    }

    /// Forget which page the printer has selected.
    pub fn forget_page(&mut self) {
        self.current = None;
    }

    /// The page that prints the most characters from here on without a change.
    fn page_for(&self, text: impl Iterator<Item = char> + Clone) -> Option<CodePage> {
        if self.fixed {
            return self.preferred;
        }
        let run = |page: CodePage| {
            text.clone()
                .take_while(|c| plain_byte(*c).is_some() || page.encode_char(*c).is_some())
                .count()
        };
        let mut best = None;
        let mut longest = 0;
        for page in self.preferred.into_iter().chain(CodePage::PREFERENCE) {
            let n = run(page);
            if n > longest {
                (best, longest) = (Some(page), n);
            }
        }
        best
    }
}

/// Characters that every page prints from the same byte: ASCII, and the
/// special spaces and hyphens that word processors and number formats insert,
/// which cannot be told apart on paper.
fn plain_byte(c: char) -> Option<u8> {
    match c {
        '\n' | '\t' | ' '..='~' => u8::try_from(c).ok(),
        '\u{a0}' | '\u{2002}'..='\u{200A}' | '\u{202F}' => Some(b' '),
        '\u{2010}' | '\u{2011}' | '\u{2212}' => Some(b'-'),
        _ => None,
    }
}

/// The characters of `text`, with `CR LF` as one line feed.
fn without_cr(text: &str) -> impl Iterator<Item = char> + Clone + '_ {
    text.char_indices()
        .filter(|&(i, c)| !(c == '\r' && text.as_bytes().get(i + 1) == Some(&b'\n')))
        .map(|(_, c)| c)
}

fn note_missing(missing: &mut Vec<char>, c: char) {
    if !missing.contains(&c) {
        missing.push(c);
    }
}

/// The Romanian letters with a comma below, for which PC852 has the forms
/// with a cedilla.
fn cedilla_form(c: char) -> Option<char> {
    Some(match c {
        '\u{218}' => '\u{15E}',
        '\u{219}' => '\u{15F}',
        '\u{21A}' => '\u{162}',
        '\u{21B}' => '\u{163}',
        _ => return None,
    })
}

/// Parse a table literal of 128 characters at compile time. `\0` stands for
/// a byte the page leaves undefined.
const fn table(text: &str) -> [char; 128] {
    let b = text.as_bytes();
    let mut out = ['\0'; 128];
    let mut at = 0;
    let mut n = 0;
    while at < b.len() {
        // The source is valid UTF-8, so only the length has to be found.
        let (len, first) = match b[at] {
            0x00..=0x7F => (1, b[at] as u32),
            0xC0..=0xDF => (2, (b[at] & 0x1F) as u32),
            0xE0..=0xEF => (3, (b[at] & 0x0F) as u32),
            _ => panic!("no table character lies outside the first Unicode plane"),
        };
        let mut code = first;
        let mut i = 1;
        while i < len {
            code = (code << 6) | (b[at + i] & 0x3F) as u32;
            i += 1;
        }
        out[n] = match char::from_u32(code) {
            Some(c) => c,
            None => panic!("not a character"),
        };
        n += 1;
        at += len;
    }
    assert!(n == 128, "a code page table has 128 characters");
    out
}

static PC437: [char; 128] = table(
    "ÇüéâäàåçêëèïîìÄÅ\
     ÉæÆôöòûùÿÖÜ¢£¥₧ƒ\
     áíóúñÑªº¿⌐¬½¼¡«»\
     ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
     ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     αßΓπΣσµτΦΘΩδ∞φε∩\
     ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
);

static KATAKANA: [char; 128] = table(
    "\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
     \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
     \0｡｢｣､･ｦｧｨｩｪｫｬｭｮｯ\
     ｰｱｲｳｴｵｶｷｸｹｺｻｼｽｾｿ\
     ﾀﾁﾂﾃﾄﾅﾆﾇﾈﾉﾊﾋﾌﾍﾎﾏ\
     ﾐﾑﾒﾓﾔﾕﾖﾗﾘﾙﾚﾛﾜﾝﾞﾟ\
     \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\
     \0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
);

static PC850: [char; 128] = table(
    "ÇüéâäàåçêëèïîìÄÅ\
     ÉæÆôöòûùÿÖÜø£Ø×ƒ\
     áíóúñÑªº¿®¬½¼¡«»\
     ░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐\
     └┴┬├─┼ãÃ╚╔╩╦╠═╬¤\
     ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀\
     ÓßÔÒõÕµþÞÚÛÙýÝ¯´\
     \u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}",
);

static PC860: [char; 128] = table(
    "ÇüéâãàÁçêÊèÍÔìÃÂ\
     ÉÀÈôõòÚùÌÕÜ¢£Ù₧Ó\
     áíóúñÑªº¿Ò¬½¼¡«»\
     ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
     ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     αßΓπΣσµτΦΘΩδ∞φε∩\
     ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
);

static PC863: [char; 128] = table(
    "ÇüéâÂà¶çêëèïî‗À§\
     ÉÈÊôËÏûù¤ÔÜ¢£ÙÛƒ\
     ¦´óú¨¸³¯Î⌐¬½¼¾«»\
     ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
     ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     αßΓπΣσµτΦΘΩδ∞φε∩\
     ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
);

static PC865: [char; 128] = table(
    "ÇüéâäàåçêëèïîìÄÅ\
     ÉæÆôöòûùÿÖÜø£Ø₧ƒ\
     áíóúñÑªº¿⌐¬½¼¡«¤\
     ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
     ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     αßΓπΣσµτΦΘΩδ∞φε∩\
     ≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}",
);

static WPC1251: [char; 128] = table(
    "ЂЃ‚ѓ„…†‡€‰Љ‹ЊЌЋЏ\
     ђ‘’“”•–—\0™љ›њќћџ\
     \u{a0}ЎўЈ¤Ґ¦§Ё©Є«¬\u{ad}®Ї\
     °±Ііґµ¶·ё№є»јЅѕї\
     АБВГДЕЖЗИЙКЛМНОП\
     РСТУФХЦЧШЩЪЫЬЭЮЯ\
     абвгдежзийклмноп\
     рстуфхцчшщъыьэюя",
);

static PC866: [char; 128] = table(
    "АБВГДЕЖЗИЙКЛМНОП\
     РСТУФХЦЧШЩЪЫЬЭЮЯ\
     абвгдежзийклмноп\
     ░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
     └┴┬├─┼╞╟╚╔╩╦╠═╬╧\
     ╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀\
     рстуфхцчшщъыьэюя\
     ЁёЄєЇїЎў°∙·√№¤■\u{a0}",
);

static WPC1252: [char; 128] = table(
    "€\0‚ƒ„…†‡ˆ‰Š‹Œ\0Ž\0\
     \0‘’“”•–—˜™š›œ\0žŸ\
     \u{a0}¡¢£¤¥¦§¨©ª«¬\u{ad}®¯\
     °±²³´µ¶·¸¹º»¼½¾¿\
     ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏ\
     ÐÑÒÓÔÕÖ×ØÙÚÛÜÝÞß\
     àáâãäåæçèéêëìíîï\
     ðñòóôõö÷øùúûüýþÿ",
);

static WPC1253: [char; 128] = table(
    "€\0‚ƒ„…†‡\0‰\0‹\0\0\0\0\
     \0‘’“”•–—\0™\0›\0\0\0\0\
     \u{a0}΅Ά£¤¥¦§¨©\0«¬\u{ad}®―\
     °±²³΄µ¶·ΈΉΊ»Ό½ΎΏ\
     ΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟ\
     ΠΡ\0ΣΤΥΦΧΨΩΪΫάέήί\
     ΰαβγδεζηθικλμνξο\
     πρςστυφχψωϊϋόύώ\0",
);

static PC852: [char; 128] = table(
    "ÇüéâäůćçłëŐőîŹÄĆ\
     ÉĹĺôöĽľŚśÖÜŤťŁ×č\
     áíóúĄąŽžĘę¬źČş«»\
     ░▒▓│┤ÁÂĚŞ╣║╗╝Żż┐\
     └┴┬├─┼Ăă╚╔╩╦╠═╬¤\
     đĐĎËďŇÍÎě┘┌█▄ŢŮ▀\
     ÓßÔŃńňŠšŔÚŕŰýÝţ´\
     \u{ad}˝˛ˇ˘§÷¸°¨˙űŘř■\u{a0}",
);

static PC858: [char; 128] = table(
    "ÇüéâäàåçêëèïîìÄÅ\
     ÉæÆôöòûùÿÖÜø£Ø×ƒ\
     áíóúñÑªº¿®¬½¼¡«»\
     ░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐\
     └┴┬├─┼ãÃ╚╔╩╦╠═╬¤\
     ðÐÊËÈ€ÍÎÏ┘┌█▄¦Ì▀\
     ÓßÔÒõÕµþÞÚÛÙýÝ¯´\
     \u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}",
);

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a over the 128 code points as little-endian 32-bit numbers,
    /// computed with Python from its own codecs.
    const CHECKSUMS: [(CodePage, u64); 12] = [
        (CodePage::Pc437, 0x0494_cb62_97fd_9a19),
        (CodePage::Katakana, 0xe569_488e_5687_ef00),
        (CodePage::Pc850, 0xee86_5b93_936c_83a5),
        (CodePage::Pc860, 0x543d_1fd6_0e43_4e04),
        (CodePage::Pc863, 0x51a3_9f5a_c51c_595e),
        (CodePage::Pc865, 0xd283_52a7_037d_671d),
        (CodePage::Wpc1251, 0xee0f_1f56_8aa6_3c8f),
        (CodePage::Pc866, 0x9631_9dcf_1d92_9585),
        (CodePage::Wpc1252, 0x36cf_b97c_c5bd_e982),
        (CodePage::Wpc1253, 0xfcaf_66af_6ed4_2160),
        (CodePage::Pc852, 0xa1c2_971a_5e5e_2112),
        (CodePage::Pc858, 0x3d36_93ab_b95e_ac53),
    ];

    #[test]
    fn tables_match_pythons_codecs() {
        for (page, want) in CHECKSUMS {
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for c in page.table() {
                for b in u32::from(*c).to_le_bytes() {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
                }
            }
            assert_eq!(hash, want, "{page}");
        }
    }

    #[test]
    fn numbers_and_names_find_their_page() {
        for page in CodePage::ALL {
            assert_eq!(CodePage::from_number(page.number()), Some(page));
            assert_eq!(CodePage::from_name(page.name()), Some(page));
            assert!(crate::rp332::BASE_CODE_PAGES.contains(&page.number()));
        }
        // Rongta's numbering, not Epson's.
        assert_eq!(CodePage::from_number(7), Some(CodePage::Pc866));
        assert_eq!(CodePage::from_number(17), Some(CodePage::Wpc1253));
        assert_eq!(CodePage::from_number(255), None);
        for (name, page) in [
            ("cp858", CodePage::Pc858),
            (" 437 ", CodePage::Pc437),
            ("Windows-1252", CodePage::Wpc1252),
            ("wpc1251", CodePage::Wpc1251),
            ("KATAKANA", CodePage::Katakana),
        ] {
            assert_eq!(CodePage::from_name(name), Some(page), "{name}");
        }
        for name in ["", "7", "16", "pc", "utf-8", "1", "cp1", "pcpc437"] {
            assert_eq!(CodePage::from_name(name), None, "{name}");
        }
    }

    #[test]
    fn every_defined_byte_survives_a_round_trip() {
        for page in CodePage::ALL {
            for byte in 0..=255u8 {
                let Some(c) = page.decode_byte(byte) else {
                    continue;
                };
                assert_eq!(page.encode_char(c), Some(byte), "{page} {byte:02X}");
            }
            assert_eq!(page.decode_byte(0x1B), None);
            assert_eq!(page.decode_byte(0x7F), None);
            assert_eq!(page.encode_char('\0'), None);
        }
    }

    #[test]
    fn known_bytes() {
        assert_eq!(CodePage::Pc858.encode("\u{20AC}").bytes, [0xD5]);
        assert_eq!(CodePage::Wpc1252.encode("\u{20AC}").bytes, [0x80]);
        assert_eq!(
            CodePage::Pc437.encode("Käse").bytes,
            [b'K', 0x84, b's', b'e']
        );
        assert_eq!(CodePage::Pc866.encode("Чек").bytes, [0x97, 0xA5, 0xAA]);
        assert_eq!(CodePage::Wpc1253.encode("ΦΠΑ").bytes, [0xD6, 0xD0, 0xC1]);
        assert_eq!(
            CodePage::Pc852.encode("Łódź").bytes,
            [0x9D, 0xA2, b'd', 0xAB]
        );
        assert_eq!(CodePage::Katakana.encode("ｶﾅ").bytes, [0xB6, 0xC5]);
        assert_eq!(CodePage::Pc866.decode(&[0x97, 0xA5, 0xAA, b'\n']), "Чек\n");
        assert_eq!(CodePage::Wpc1252.decode(&[0x81, 0x1B]), "\u{FFFD}\u{FFFD}");
    }

    #[test]
    fn encoded_text_is_introduced_by_the_page() {
        let e = CodePage::Pc858.encode("5 \u{20AC}");
        assert_eq!(
            e.to_escpos(),
            [0x1C, 0x2E, 0x1B, 0x74, 19, b'5', b' ', 0xD5]
        );
        assert_eq!(e.complete().unwrap(), e.to_escpos());
    }

    #[test]
    fn missing_characters_are_listed_once_and_named() {
        let e = CodePage::Pc437.encode("5 \u{20AC} + 3 \u{20AC} \u{6F22}");
        assert_eq!(e.bytes, b"5 ? + 3 ? ?");
        assert_eq!(e.missing, ['\u{20AC}', '\u{6F22}']);
        let text = e.complete().unwrap_err().to_string();
        assert!(text.contains("\u{20AC} (U+20AC)") && text.contains("U+6F22"));
        let many = Unprintable {
            chars: ('\u{4E00}'..'\u{4E0A}').collect(),
        };
        assert!(many.to_string().ends_with("and 2 more"));
    }

    #[test]
    fn text_cannot_carry_commands() {
        for bad in [
            "a\u{1B}@",
            "\u{1D}V\0",
            "\u{10}\u{14}",
            "\u{7F}",
            "a\rb",
            "\u{85}",
        ] {
            assert!(encode_text(bad).is_err(), "{bad:?}");
            for page in CodePage::ALL {
                let e = page.encode(bad);
                assert!(!e.missing.is_empty() || !bad.is_ascii(), "{bad:?}");
                assert!(e.bytes.iter().all(|b| *b >= 0x20), "{bad:?}");
            }
        }
        assert_eq!(encode_text("a\r\nb\tc").unwrap(), b"a\nb\tc");
    }

    #[test]
    fn automatic_choice() {
        assert_eq!(choose_page("Total 5.00"), Some(CodePage::Pc437));
        assert_eq!(choose_page("Crème brûlée"), Some(CodePage::Pc437));
        assert_eq!(choose_page("Café 5 \u{20AC}"), Some(CodePage::Pc858));
        assert_eq!(
            choose_page("\u{201E}Café\u{201C} \u{2013} 5 \u{20AC}"),
            Some(CodePage::Wpc1252)
        );
        assert_eq!(choose_page("Dvořák"), Some(CodePage::Pc852));
        assert_eq!(choose_page("Чек"), Some(CodePage::Pc866));
        assert_eq!(choose_page("Ευχαριστώ"), Some(CodePage::Wpc1253));
        assert_eq!(choose_page("\u{6F22}"), None);
        assert_eq!(choose_page("Кафе Müller"), None);
    }

    #[test]
    fn ascii_stays_unchanged_and_mixed_text_changes_pages() {
        assert_eq!(encode_text("Total 5.00\n").unwrap(), b"Total 5.00\n");
        let out = encode_text("Müller Чек").unwrap();
        let mut want = b"M".to_vec();
        want.extend(CodePage::Pc437.select());
        want.extend(b"\x81ller ");
        want.extend(CodePage::Pc866.select());
        want.extend([0x97, 0xA5, 0xAA]);
        assert_eq!(out, want);

        let mut enc = TextEncoder::new(Some(CodePage::Pc858));
        let mut out = Vec::new();
        assert!(enc.push(&mut out, "é").is_empty());
        assert!(enc.push(&mut out, "é").is_empty());
        assert_eq!(out, [0x1C, 0x2E, 0x1B, 0x74, 19, 0x82, 0x82]);
        enc.forget_page();
        assert!(enc.push(&mut out, "é").is_empty());
        assert_eq!(&out[7..], [0x1C, 0x2E, 0x1B, 0x74, 19, 0x82]);
    }

    #[test]
    fn a_fixed_page_is_never_left() {
        let mut enc = TextEncoder::fixed(CodePage::Pc437);
        let mut out = Vec::new();
        assert_eq!(enc.push(&mut out, "é\u{20AC}"), ['\u{20AC}']);
        assert_eq!(out, [0x1C, 0x2E, 0x1B, 0x74, 0, 0x82, b'?']);
    }

    #[test]
    fn typographic_spaces_and_hyphens_print_plain() {
        // 1 234,50 as French number formats write it, with U+202F.
        assert_eq!(encode_text("1\u{202F}234,50").unwrap(), b"1 234,50");
        // The older one, U+00A0, has a byte on most pages but needs none.
        assert_eq!(encode_text("1\u{a0}234,50").unwrap(), b"1 234,50");
        // Choosing a page for each of them took minutes.
        assert_eq!(
            encode_text(&"\u{202F}".repeat(100_000)).unwrap(),
            [b' '; 100_000]
        );
        assert_eq!(encode_text("\u{2212}5 A\u{2011}B").unwrap(), b"-5 A-B");
        assert_eq!(choose_page("\u{218}i"), Some(CodePage::Pc852));
    }
}
