//! Files that a user has for receipts: text as Windows programs write it, and
//! the pictures that a template names.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use rongta_escpos::codepage::CodePage;
use rongta_escpos::Bitmap;

use crate::options::ImageOptions;

/// The text of a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text {
    pub text: String,
    /// The file does not say how its characters are stored, and they were read
    /// as Windows-1252, the code page of Western Europe. Excel writes a plain
    /// CSV file with the code page of the PC, which can be another one.
    pub guessed: bool,
}

const NOT_UTF_8: &str = "it is not UTF-8 text. Save it as UTF-8 (in Excel: CSV UTF-8)";

impl Text {
    /// The text, or an error if its characters are a guess. For text whose
    /// mistakes nobody would see, such as that of a QR code.
    pub fn certain(self) -> Result<String, String> {
        if self.guessed {
            return Err(NOT_UTF_8.into());
        }
        Ok(self.text)
    }
}

/// Read text as Notepad, Excel and PowerShell write it: UTF-8, UTF-16 with a
/// mark in front, or the Windows code page of Western Europe. Line ends stay
/// as they are. The error is a part of a sentence about the file ("it is not
/// ...") without a full stop at the end.
pub fn text(data: &[u8]) -> Result<Text, String> {
    if data.starts_with(b"PK\x03\x04") {
        return Err(
            "it is a workbook or an archive and not a text file. In Excel, save it as CSV UTF-8"
                .into(),
        );
    }
    let utf16 = |data: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, rest) = data.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
        let text = String::from_utf16(&units).ok().filter(|_| rest.is_empty());
        text.ok_or("its text is damaged")
    };
    let mut guessed = false;
    let text = match data {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes)?,
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes)?,
        _ => match std::str::from_utf8(data) {
            Ok(text) => text.trim_start_matches('\u{feff}').to_string(),
            Err(_) => {
                guessed = true;
                windows_1252(data)
            }
        },
    };
    if text.contains('\0') {
        return Err("it is not a text file".into());
    }
    if guessed && text.contains(char::REPLACEMENT_CHARACTER) {
        // Another code page, or no text at all.
        return Err(NOT_UTF_8.into());
    }
    Ok(Text { text, guessed })
}

fn windows_1252(data: &[u8]) -> String {
    // The code page of the printer has the same characters, but no control
    // codes other than the line feed and the tab.
    let lines = data.split(|b| *b == b'\r');
    let lines: Vec<String> = lines.map(|line| CodePage::Wpc1252.decode(line)).collect();
    lines.join("\r")
}

/// Pictures that a run or a preview has read already. All receipts of a run
/// get the same one, also when the file changes meanwhile.
#[derive(Default)]
pub struct Pictures(BTreeMap<(String, u16), Bitmap>);

impl Pictures {
    /// A table can name another picture in every row.
    const MOST: usize = 100;

    /// The picture `name` in `folder` (see [`picture`]) for paper with
    /// `width` dots. `read` makes dots of a file.
    pub fn get(
        &mut self,
        folder: &Path,
        name: &str,
        width: u16,
        read: impl FnOnce(&str, &ImageOptions) -> Result<Bitmap, String>,
    ) -> Result<Bitmap, String> {
        let key = (name.to_string(), width);
        if let Some(known) = self.0.get(&key) {
            return Ok(known.clone());
        }
        let path = picture(folder, name)?;
        let path = path
            .to_str()
            .ok_or("the path of the picture cannot be read")?;
        let dots = read(path, &ImageOptions::for_dots(width.into()))?;
        if self.0.len() >= Self::MOST {
            self.0.clear();
        }
        self.0.insert(key, dots.clone());
        Ok(dots)
    }

    /// Read the files again.
    pub fn forget(&mut self) {
        self.0.clear();
    }
}

/// The path of the picture `name` in `folder` or below it. The name can come
/// from a table that somebody else has written, so it must not lead to any
/// other file, also not through a link.
fn picture(folder: &Path, name: &str) -> Result<PathBuf, String> {
    let outside = || {
        format!(
            "\"{name}\" is not the name of a picture in {} or in a folder below it",
            folder.display()
        )
    };
    let path = Path::new(name);
    let plain = path.components().all(|c| matches!(c, Component::Normal(_)));
    // A colon names a drive or a hidden stream of a file on Windows.
    if name.is_empty() || !plain || name.contains(':') {
        return Err(outside());
    }
    let file = folder.join(path);
    if !file.is_file() {
        return Err(format!(
            "there is no picture {name} in {}",
            folder.display()
        ));
    }
    let resolve = |path: &Path| {
        path.canonicalize()
            .map_err(|e| format!("cannot open {}: {e}", path.display()))
    };
    // A link inside the folder can lead out of it.
    if !resolve(&file)?.starts_with(resolve(folder)?) {
        return Err(outside());
    }
    // Not the resolved path: Windows writes it as `\\?\C:\...`, which nobody
    // knows from a message.
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_dir::TestDir;

    #[test]
    fn text_is_read_as_windows_programs_write_it() {
        let wide = |unit: fn(u16) -> [u8; 2], mark: [u8; 2]| {
            let units = "Größe €\r\n".encode_utf16().flat_map(unit);
            mark.into_iter().chain(units).collect::<Vec<u8>>()
        };
        for (data, guessed) in [
            ("Größe €\r\n".as_bytes().to_vec(), false),
            ("\u{feff}Größe €\r\n".as_bytes().to_vec(), false),
            (wide(u16::to_le_bytes, [0xFF, 0xFE]), false),
            (wide(u16::to_be_bytes, [0xFE, 0xFF]), false),
            (b"Gr\xF6\xDFe \x80\r\n".to_vec(), true),
        ] {
            let text = text(&data).unwrap();
            assert_eq!((text.text.as_str(), text.guessed), ("Größe €\r\n", guessed));
            assert_eq!(text.certain().is_err(), guessed);
        }
        // A workbook, half a character, an image and Japanese in the code
        // page of its Windows.
        for (data, reason) in [
            (&b"PK\x03\x04..."[..], "CSV UTF-8"),
            (b"\xff\xfea", "damaged"),
            (b"a\0b", "not a text file"),
            (b"\x89PNG\r\n\x1a\n", "not UTF-8"),
            (b"\x83\x81\x83j", "not UTF-8"),
        ] {
            let message = text(data).unwrap_err();
            assert!(message.contains(reason), "{message}");
            assert!(!message.ends_with('.'), "{message}");
        }
    }

    #[test]
    fn pictures_stay_below_the_folder_of_the_template() {
        let dir = TestDir::new("pictures");
        let folder = dir.0.join("templates");
        std::fs::create_dir_all(folder.join("logos")).unwrap();
        for file in ["secret.png", "templates/logo.png", "templates/logos/a.png"] {
            std::fs::write(dir.0.join(file), "x").unwrap();
        }
        assert_eq!(picture(&folder, "logo.png"), Ok(folder.join("logo.png")));
        assert!(picture(&folder, "logos/a.png").is_ok());
        let absolute = dir.0.join("secret.png");
        for name in [
            "",
            "..",
            "../secret.png",
            "logos/../../secret.png",
            absolute.to_str().unwrap(),
            "C:secret.png",
            "logo.png:stream",
        ] {
            let error = picture(&folder, name).unwrap_err();
            assert!(
                error.contains("is not the name of a picture"),
                "{name}: {error}"
            );
        }
        for name in ["none.png", "logos"] {
            let error = picture(&folder, name).unwrap_err();
            assert!(
                error.starts_with(&format!("there is no picture {name} in ")),
                "{error}"
            );
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&absolute, folder.join("link.png")).unwrap();
            assert!(picture(&folder, "link.png").is_err());
        }
    }
}
