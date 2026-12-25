//! Files that a command writes where the user wants them.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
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

/// Write `text` to `file`, or to stdout for `-`.
pub(crate) fn write(file: &str, text: &str) -> Outcome {
    if file == "-" {
        output::raw(text.as_bytes());
        return Ok(());
    }
    replace(Path::new(file), text)?;
    note!("wrote {file}");
    Ok(())
}

/// Write a file in one step: until the new text is complete the old one
/// stays, and a program that reads the file never sees a part of it.
pub(crate) fn replace(path: &Path, text: &str) -> Outcome {
    // A link stays, and the file it leads to is replaced.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let written = match fs::metadata(&target) {
        // Something like /dev/null or NUL. For a folder this gives the error.
        Ok(found) if !found.is_file() => fs::write(&target, text),
        _ => {
            let mut name = target.clone().into_os_string();
            name.push(format!(".{}.tmp", std::process::id()));
            replace_through(&PathBuf::from(name), &target, text)
        }
    };
    written.map_err(|e| format!("cannot write {}: {e}", path.display()).into())
}

fn replace_through(temporary: &Path, target: &Path, text: &str) -> io::Result<()> {
    // A file that somebody else put there is neither followed nor removed.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all());
    drop(file);
    let replaced = written.and_then(|()| fs::rename(temporary, target));
    if replaced.is_err() {
        let _ = fs::remove_file(temporary);
    }
    replaced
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
        assert!(replace_through(&taken, &file, "third\n").is_err());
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
}
