//! Fonts of Windows for the writing systems that the built-in fonts lack:
//! names of printers, receipts and file names can be in any language.
//!
//! Nothing is bundled and nothing is read at start. When a character that no
//! font so far can draw comes up, egui asks the providers below in order. The
//! first one whose font has it reads its file, once. A file that is missing,
//! too large or damaged is left out, and the characters stay boxes.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use eframe::egui;
use egui::epaint::text::{FallbackRequest, FontInsert, FontProvider};
use egui::FontData;

/// The largest font file that is read. The Chinese fonts of Windows have
/// about 20 MB.
const MAX_FILE: u64 = 40 << 20;

/// What a font file is good for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writing {
    /// Chinese characters and Japanese syllables with their punctuation.
    ChineseJapanese,
    /// Korean syllables, and Chinese characters.
    Korean,
    /// Thai and Lao.
    Thai,
    /// Any other character, Arabic and Hebrew above all.
    Other,
}

/// Fonts that every Windows 10 and 11 has, whatever its language.
const FILES: [(&str, Writing); 8] = [
    ("msyh.ttc", Writing::ChineseJapanese),     // Microsoft YaHei
    ("msjh.ttc", Writing::ChineseJapanese),     // Microsoft JhengHei
    ("YuGothM.ttc", Writing::ChineseJapanese),  // Yu Gothic
    ("msgothic.ttc", Writing::ChineseJapanese), // MS Gothic
    ("malgun.ttf", Writing::Korean),            // Malgun Gothic
    ("LeelawUI.ttf", Writing::Thai),            // Leelawadee UI
    ("segoeui.ttf", Writing::Other),            // Segoe UI
    ("tahoma.ttf", Writing::Other),             // Tahoma
];

impl Writing {
    fn has(self, c: char) -> bool {
        let chinese = matches!(c,
            '\u{2E80}'..='\u{303F}' | '\u{3100}'..='\u{312F}' | '\u{31A0}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}' | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FFEF}'
            | '\u{20000}'..='\u{3FFFF}');
        let korean = matches!(c,
            '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{A960}'..='\u{A97F}'
            | '\u{AC00}'..='\u{D7FF}');
        let japanese = matches!(c, '\u{3040}'..='\u{30FF}');
        let thai = matches!(c, '\u{0E00}'..='\u{0EFF}');
        match self {
            Writing::ChineseJapanese => chinese || japanese,
            Writing::Korean => korean || chinese,
            Writing::Thai => thai,
            Writing::Other => !chinese && !japanese && !korean,
        }
    }
}

/// One font file, read when it is needed.
struct FontFile {
    path: PathBuf,
    writing: Writing,
    data: OnceLock<Option<FontData>>,
}

impl FontProvider for FontFile {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        if !self.writing.has(request.cluster.chars().next()?) {
            return None;
        }
        let data = self.data.get_or_init(|| read(&self.path)).clone()?;
        // egui adds the font to the family it asked for. It goes on to the
        // next provider when this font does not have the character.
        Some(FontInsert::new(
            &self.path.display().to_string(),
            data,
            Vec::new(),
        ))
    }
}

fn read(path: &Path) -> Option<FontData> {
    let file = std::fs::File::open(path).ok()?;
    let size = file.metadata().ok()?.len();
    if size > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_FILE).read_to_end(&mut bytes).ok()?;
    Some(FontData::from_owned(bytes))
}

/// The fonts of `folder` in the order in which they are asked. Chinese and
/// Japanese write many of the same characters differently, so the font for
/// the user's language comes first.
fn files(folder: &Path, language: u16) -> Vec<FontFile> {
    let first = first_file(language);
    let (mut files, others): (Vec<_>, Vec<_>) =
        FILES.into_iter().partition(|(name, _)| *name == first);
    files.extend(others);
    files
        .into_iter()
        .map(|(name, writing)| FontFile {
            path: folder.join(name),
            writing,
            data: OnceLock::new(),
        })
        .collect()
}

/// The font for the Chinese characters of a Windows language number.
fn first_file(language: u16) -> &'static str {
    const PRIMARY: u16 = 0x3FF;
    match language {
        // Taiwan, Hong Kong and Macao.
        0x0404 | 0x0C04 | 0x1404 => "msjh.ttc",
        _ if language & PRIMARY == 0x11 => "YuGothM.ttc",
        _ if language & PRIMARY == 0x12 => "malgun.ttf",
        _ => "msyh.ttc",
    }
}

/// Let `ctx` use the fonts of this Windows.
pub(super) fn add_system_fonts(ctx: &egui::Context) {
    #[cfg(windows)]
    let language = {
        // SAFETY: no arguments; it reads a setting of the user.
        unsafe { windows_sys::Win32::Globalization::GetUserDefaultLangID() }
    };
    #[cfg(not(windows))]
    let language = 0;
    if let Some(folder) = crate::known_folder::fonts() {
        add(ctx, files(&folder, language));
    }
}

fn add(ctx: &egui::Context, files: Vec<FontFile>) {
    for file in files {
        ctx.add_font_provider(Arc::new(file));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{FontDefinitions, FontId};

    /// The files that are asked for a character, in order.
    fn asked(language: u16, c: char) -> Vec<String> {
        files(Path::new(""), language)
            .iter()
            .filter(|file| file.writing.has(c))
            .map(|file| file.path.display().to_string())
            .collect()
    }

    #[test]
    fn every_writing_system_has_a_font() {
        const ENGLISH: u16 = 0x0409;
        for (text, first) in [
            ("收据打印机，。", "msyh.ttc"),
            ("レシート「プリンター」", "msyh.ttc"),
            ("영수증ㄱ", "malgun.ttf"),
            ("طابعة", "segoeui.ttf"),
            ("ﻻ", "segoeui.ttf"),
            ("מדפסת", "segoeui.ttf"),
            ("เครื่องพิมพ์", "LeelawUI.ttf"),
            ("Տպիչ", "segoeui.ttf"),
        ] {
            for c in text.chars() {
                assert_eq!(asked(ENGLISH, c)[0], first, "{c:?}");
            }
        }
        // More than one font can help out.
        assert!(asked(ENGLISH, '受').len() > 3);
        assert!(asked(ENGLISH, 'ท').len() > 2);
    }

    #[test]
    fn the_language_of_the_user_comes_first() {
        for (language, first) in [
            (0x0411, "YuGothM.ttc"),
            (0x0412, "malgun.ttf"),
            (0x0404, "msjh.ttc"),
            (0x0804, "msyh.ttc"),
            (0x0407, "msyh.ttc"),
        ] {
            assert_eq!(asked(language, '受')[0], first, "{language:#x}");
            assert_eq!(files(Path::new(""), language).len(), FILES.len());
        }
        // The Korean font has no Japanese syllables.
        assert!(!asked(0x0412, 'レ').contains(&"malgun.ttf".to_string()));
    }

    /// Uses a font of egui in the place of one of Windows: one letter is in
    /// Ubuntu-Light and not in Hack.
    #[test]
    fn missing_letters_come_from_the_folder() {
        const LETTER: char = 'Ə';
        let folder =
            std::env::temp_dir().join(format!("wrongta-gui-test-fonts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut fonts = FontDefinitions::default();
        let other = fonts.font_data.remove("Ubuntu-Light").unwrap();
        for family in fonts.families.values_mut() {
            family.retain(|name| name == "Hack");
        }
        let has_letters = |c: char| {
            let ctx = egui::Context::default();
            ctx.set_fonts(fonts.clone());
            add(&ctx, files(&folder, 0));
            let mut found = [false; 2];
            // The fonts are in use from the pass after the one they were
            // added in.
            for _ in 0..2 {
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    found = [FontId::proportional(14.0), FontId::monospace(14.0)]
                        .map(|font| ui.ctx().fonts_mut(|f| f.has_glyph(&font, c)));
                });
                output.textures_delta.clear();
            }
            found
        };
        // Nothing there, and a damaged file: the letter stays a box.
        assert_eq!(has_letters(LETTER), [false; 2]);
        std::fs::write(folder.join("segoeui.ttf"), b"not a font").unwrap();
        assert_eq!(has_letters(LETTER), [false; 2]);
        // The next file has the letter, for both families.
        std::fs::write(folder.join("tahoma.ttf"), other.bytes()).unwrap();
        assert_eq!(has_letters(LETTER), [true; 2]);
        assert_eq!(has_letters('受'), [false; 2]);
        // A file of absurd size is not read.
        let file = std::fs::File::create(folder.join("tahoma.ttf")).unwrap();
        file.set_len(MAX_FILE + 1).unwrap();
        assert!(read(&folder.join("tahoma.ttf")).is_none());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
