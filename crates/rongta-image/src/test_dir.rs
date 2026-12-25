//! A folder for the files of one test.

use std::path::PathBuf;

/// Deleted with its contents when it goes out of scope.
pub struct TestDir(pub PathBuf);

impl TestDir {
    /// `tag` must be unique among the tests of a program.
    pub fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wrongta-image-{tag}-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    /// The path of a file in the folder, as text like a user enters it.
    pub fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
