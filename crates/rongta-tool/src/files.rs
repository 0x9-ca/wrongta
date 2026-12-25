//! Files that a command reads and writes where the user wants them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{Failure, Outcome};
use crate::output::{self, note};

/// `file` may be `-` for stdout, but not when that holds a JSON document.
pub(crate) fn check(file: &str) -> Outcome {
    if file == "-" && output::json() {
        return Err(Failure::usage(
            "--json cannot be used with the file `-`: both write to stdout. Nothing was done",
        ));
    }
    Ok(())
}

/// [`check`] for data that is not text. Bytes on a terminal are of no use, and
/// Windows refuses to show them.
pub(crate) fn check_binary(file: &str) -> Outcome {
    if file == "-" && !output::json() && io::stdout().is_terminal() {
        return Err(Failure::usage(
            "the file `-` is stdout, and the data cannot be shown on a terminal. Give a file \
             name, or pass the output on with `|` or `>`. Nothing was done",
        ));
    }
    check(file)
}

/// Write `data` to `file`, or to stdout for `-`.
pub(crate) fn write(file: &str, data: impl AsRef<[u8]>) -> Outcome {
    if file == "-" {
        output::raw(data.as_ref());
        return Ok(());
    }
    replace(Path::new(file), data)?;
    note!("wrote {file}");
    Ok(())
}

/// Write a file in one step: until the new data is complete the old file
/// stays, and a program that reads the file never sees a part of it.
pub(crate) fn replace(path: &Path, data: impl AsRef<[u8]>) -> Outcome {
    let data = data.as_ref();
    // A link stays, and the file it leads to is replaced.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let written = match fs::metadata(&target) {
        // Something like /dev/null or NUL. For a folder this gives the error.
        Ok(found) if !found.is_file() => fs::write(&target, data),
        _ => {
            let mut name = target.clone().into_os_string();
            name.push(format!(".{}.tmp", std::process::id()));
            replace_through(&PathBuf::from(name), &target, data)
        }
    };
    written.map_err(|e| format!("cannot write {}: {e}", path.display()).into())
}

fn replace_through(temporary: &Path, target: &Path, data: &[u8]) -> io::Result<()> {
    // A file that somebody else put there is neither followed nor removed.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    let written = file
        .write_all(data)
        .and_then(|()| file.sync_all());
    drop(file);
    let replaced = written.and_then(|()| fs::rename(temporary, target));
    if replaced.is_err() {
        let _ = fs::remove_file(temporary);
    }
    replaced
}

/// Create `folder`, or use it when it is empty. Files of a set among others
/// could not be told apart, and none may be overwritten.
pub(crate) fn new_folder(folder: &str) -> Outcome<PathBuf> {
    let path = PathBuf::from(folder);
    match fs::create_dir(&path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            let empty = fs::read_dir(&path).map(|mut entries| entries.next().is_none());
            if !empty.map_err(|e| format!("cannot use {folder}: {e}"))? {
                return Err(format!("{folder} is not empty. Name a new folder").into());
            }
        }
        created => created.map_err(|e| format!("cannot create {folder}: {e}"))?,
    }
    Ok(path)
}

/// Read `file`, or stdin for `-`. More than `most` bytes are an error, so that
/// a wrong file or an endless pipe cannot fill the memory.
pub(crate) fn read(file: &str, most: u64) -> Outcome<Vec<u8>> {
    let read = || -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        let input: &mut dyn Read = if file == "-" {
            &mut io::stdin().lock()
        } else {
            &mut File::open(file)?
        };
        input.take(most + 1).read_to_end(&mut data)?;
        if data.len() as u64 > most {
            let limit = most >> 20;
            return Err(io::Error::other(format!("it is larger than {limit} MiB")));
        }
        Ok(data)
    };
    read().map_err(|e| format!("cannot read {}: {e}", source_name(file)).into())
}

/// Read a text file: UTF-8, or UTF-16 with a mark in front, which Windows
/// PowerShell writes. Any other encoding would have to be guessed, and a wrong
/// guess is only noticed on paper.
pub(crate) fn read_text(file: &str, most: u64) -> Outcome<String> {
    text(&read(file, most)?)
        .map_err(|reason| format!("cannot read {}: {reason}", source_name(file)).into())
}

/// `file` as the user knows it.
pub(crate) fn source_name(file: &str) -> &str {
    match file {
        "-" => "stdin",
        file => file,
    }
}

fn text(data: &[u8]) -> Result<String, &'static str> {
    if data.starts_with(b"PK\x03\x04") {
        return Err("it is a workbook or an archive and not a text file. In Excel, save it as CSV UTF-8");
    }
    let utf16 = |data: &[u8], unit: fn([u8; 2]) -> u16| {
        let (pairs, rest) = data.as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|pair| unit(*pair)).collect();
        String::from_utf16(&units)
            .ok()
            .filter(|_| rest.is_empty())
            .ok_or("its UTF-16 text is damaged")
    };
    let text = match data {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes)?,
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes)?,
        _ => std::str::from_utf8(data)
            .map_err(|_| "it is not UTF-8 text. Save it as UTF-8 (in Excel: CSV UTF-8)")?
            .trim_start_matches('\u{feff}')
            .to_string(),
    };
    if text.contains('\0') {
        return Err("it is not a text file");
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_as_a_whole() {
        let dir = std::env::temp_dir().join(format!("wrongta-tool-files-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("printer.prom");
        for text in ["first\n", "second\n"] {
            replace(&file, text).unwrap();
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
        assert!(replace(&dir, "text").is_err());
        assert!(replace(&dir.join("missing").join("file"), "text").is_err());
        // The temporary file of another program is left alone.
        let taken = dir.join("taken.tmp");
        fs::write(&taken, "other").unwrap();
        assert!(replace_through(&taken, &file, b"third\n").is_err());
        assert_eq!(fs::read_to_string(&taken).unwrap(), "other");
        assert_eq!(fs::read_to_string(&file).unwrap(), "second\n");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        #[cfg(unix)]
        {
            let link = dir.join("link");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            replace(&link, "through the link\n").unwrap();
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
            assert_eq!(fs::read_to_string(&file).unwrap(), "through the link\n");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn text_is_read_as_windows_programs_write_it() {
        let wide = |unit: fn(u16) -> [u8; 2], mark: [u8; 2]| {
            let units = "Caf\u{e9}\n".encode_utf16().flat_map(unit);
            mark.into_iter().chain(units).collect::<Vec<u8>>()
        };
        for data in [
            "Caf\u{e9}\n".as_bytes().to_vec(),
            "\u{feff}Caf\u{e9}\n".as_bytes().to_vec(),
            wide(u16::to_le_bytes, [0xFF, 0xFE]),
            wide(u16::to_be_bytes, [0xFE, 0xFF]),
        ] {
            assert_eq!(text(&data).unwrap(), "Caf\u{e9}\n");
        }
        // The Windows code page, a workbook, half a character and an image.
        for (data, reason) in [
            (&b"Caf\xe9"[..], "CSV UTF-8"),
            (b"PK\x03\x04...", "workbook"),
            (b"\xff\xfea", "damaged"),
            (b"a\0b", "not a text file"),
        ] {
            assert!(text(data).unwrap_err().contains(reason), "{data:?}");
        }
    }

    #[test]
    fn a_file_has_a_size_limit() {
        let file = std::env::temp_dir().join(format!("wrongta-tool-read-{}", std::process::id()));
        fs::write(&file, [b'x'; 100]).unwrap();
        let path = file.to_str().unwrap();
        assert_eq!(read(path, 100).unwrap().len(), 100);
        assert!(read(path, 99).unwrap_err().message.contains("larger"));
        fs::remove_file(&file).unwrap();
        assert!(read(path, 100).unwrap_err().message.contains(path));
    }
}
