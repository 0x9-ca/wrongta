//! In-memory dialog template for the Rongta property page.
//!
//! `PROPSHEETPAGEW` with `PSP_DLGINDIRECT` points at a `DLGTEMPLATE` in
//! memory. Building it by hand (instead of shipping a resource) keeps the DLL
//! free of resource-compiler dependencies and lets the layout be unit tested.

/// Control ids used by the dialog procedure.
pub const ID_LIST: i32 = 100;
pub const ID_VALUE: i32 = 101;
pub const ID_SET: i32 = 102;
pub const ID_RELOAD: i32 = 103;
pub const ID_OPEN: i32 = 104;
pub const ID_HELP: i32 = 105;
pub const ID_INFO: i32 = 106;

const BUTTON: u16 = 0x0080;
const EDIT: u16 = 0x0081;
const STATIC: u16 = 0x0082;
const LISTBOX: u16 = 0x0083;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const WS_BORDER: u32 = 0x0080_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const DS_SETFONT: u32 = 0x40;
/// Without it a static control shows `&` as an underline below the next
/// character. Port names (`ID-5&2a5d1e1&0&2`) and queue names contain it.
const SS_NOPREFIX: u32 = 0x0080;
const ES_AUTOHSCROLL: u32 = 0x0080;
const LBS_NOTIFY: u32 = 0x0001;
const LBS_HASSTRINGS: u32 = 0x0040;
const LBS_NOINTEGRALHEIGHT: u32 = 0x0100;

/// Height of the page. Dialog units: an average character is 4 wide and a
/// line of text is 8 high.
const PAGE_HEIGHT: i16 = 232;
/// Size of the help text ([`ID_HELP`]), which has to hold the longest text of
/// `model::help_text`.
pub const HELP_WIDTH: i16 = 286;
pub const HELP_HEIGHT: i16 = 48;

struct Builder(Vec<u8>);

impl Builder {
    fn new() -> Self {
        Builder(Vec::new())
    }
    fn u16(&mut self, value: u16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn i16(&mut self, value: i16) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn u32(&mut self, value: u32) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }
    fn wstr(&mut self, text: &str) {
        for unit in text.encode_utf16() {
            self.u16(unit);
        }
        self.u16(0);
    }
    fn align4(&mut self) {
        while !self.0.len().is_multiple_of(4) {
            self.u16(0);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        &mut self,
        style: u32,
        x: i16,
        y: i16,
        cx: i16,
        cy: i16,
        id: i32,
        class: u16,
        text: &str,
    ) {
        self.align4();
        self.u32(style);
        self.u32(0);
        self.i16(x);
        self.i16(y);
        self.i16(cx);
        self.i16(cy);
        self.u16(id as u16);
        self.u16(0xFFFF);
        self.u16(class);
        self.wstr(text);
        self.u16(0); // creation data size
    }
}

/// Build the complete dialog template.
pub fn build_dialog() -> Vec<u8> {
    let mut b = Builder::new();
    // Header: a child page with a font, no caption of its own.
    b.u32(WS_CHILD | WS_VISIBLE | DS_SETFONT);
    b.u32(0);
    b.u16(7); // item count
    b.i16(0);
    b.i16(0);
    b.i16(300);
    b.i16(PAGE_HEIGHT);
    b.u16(0); // no menu
    b.u16(0); // default window class
    b.wstr(""); // title comes from PROPSHEETPAGEW.pszTitle
    b.u16(9); // font size
    b.wstr("Segoe UI");

    let static_style = WS_CHILD | WS_VISIBLE | SS_NOPREFIX;
    let button_style = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
    b.item(
        static_style,
        7,
        7,
        286,
        42,
        ID_INFO,
        STATIC,
        "Settings are stored for this printer port.",
    );
    b.item(
        WS_CHILD
            | WS_VISIBLE
            | WS_TABSTOP
            | WS_BORDER
            | WS_VSCROLL
            | LBS_NOTIFY
            | LBS_HASSTRINGS
            | LBS_NOINTEGRALHEIGHT,
        7,
        52,
        180,
        120,
        ID_LIST,
        LISTBOX,
        "",
    );
    b.item(
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL,
        192,
        52,
        101,
        14,
        ID_VALUE,
        EDIT,
        "",
    );
    b.item(button_style, 192, 70, 50, 14, ID_SET, BUTTON, "Set");
    b.item(button_style, 245, 70, 48, 14, ID_RELOAD, BUTTON, "Reload");
    b.item(
        button_style,
        192,
        90,
        101,
        14,
        ID_OPEN,
        BUTTON,
        "Open full tool",
    );
    b.item(
        static_style,
        7,
        178,
        HELP_WIDTH,
        HELP_HEIGHT,
        ID_HELP,
        STATIC,
        "",
    );
    b.0
}

/// [`build_dialog`] packed into `u32` words.
///
/// `DLGTEMPLATE` must be DWORD aligned, which a `Vec<u8>` does not
/// guarantee. The template length is always a multiple of two; a trailing
/// half word is zero padded.
pub fn build_dialog_words() -> Vec<u32> {
    build_dialog()
        .chunks(4)
        .map(|chunk| {
            let mut word = [0u8; 4];
            word[..chunk.len()].copy_from_slice(chunk);
            u32::from_le_bytes(word)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u16(data: &[u8], at: &mut usize) -> u16 {
        let v = u16::from_le_bytes([data[*at], data[*at + 1]]);
        *at += 2;
        v
    }
    fn read_u32(data: &[u8], at: &mut usize) -> u32 {
        let v = u32::from_le_bytes([data[*at], data[*at + 1], data[*at + 2], data[*at + 3]]);
        *at += 4;
        v
    }
    fn read_wstr(data: &[u8], at: &mut usize) -> String {
        let mut units = Vec::new();
        loop {
            let unit = read_u16(data, at);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        String::from_utf16(&units).unwrap()
    }

    #[test]
    fn template_is_well_formed() {
        let data = build_dialog();
        let mut at = 0;
        let style = read_u32(&data, &mut at);
        assert_eq!(style & WS_CHILD, WS_CHILD);
        assert_eq!(read_u32(&data, &mut at), 0);
        let count = read_u16(&data, &mut at);
        assert_eq!(count, 7);
        let rect = |at: &mut usize| [(); 4].map(|()| read_u16(&data, at));
        let [_, _, page_width, page_height] = rect(&mut at);
        assert_eq!(read_u16(&data, &mut at), 0); // menu
        assert_eq!(read_u16(&data, &mut at), 0); // class
        assert_eq!(read_wstr(&data, &mut at), "");
        assert_eq!(read_u16(&data, &mut at), 9); // font size
        assert_eq!(read_wstr(&data, &mut at), "Segoe UI");

        let mut ids = Vec::new();
        for _ in 0..count {
            while !at.is_multiple_of(4) {
                read_u16(&data, &mut at);
            }
            let style = read_u32(&data, &mut at);
            read_u32(&data, &mut at); // ex style
            let [x, y, width, height] = rect(&mut at);
            assert!(x + width <= page_width && y + height <= page_height);
            ids.push(read_u16(&data, &mut at) as i32);
            assert_eq!(read_u16(&data, &mut at), 0xFFFF);
            let class = read_u16(&data, &mut at);
            assert!(class != STATIC || style & SS_NOPREFIX != 0);
            read_wstr(&data, &mut at);
            assert_eq!(read_u16(&data, &mut at), 0); // creation data
        }
        assert_eq!(at, data.len());
        assert_eq!(
            ids,
            vec![ID_INFO, ID_LIST, ID_VALUE, ID_SET, ID_RELOAD, ID_OPEN, ID_HELP]
        );
    }

    #[test]
    fn word_template_matches_bytes() {
        let bytes = build_dialog();
        let words = build_dialog_words();
        assert_eq!(words.len(), bytes.len().div_ceil(4));
        let packed: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        assert_eq!(&packed[..bytes.len()], &bytes[..]);
        assert!(packed[bytes.len()..].iter().all(|&b| b == 0));
    }
}
