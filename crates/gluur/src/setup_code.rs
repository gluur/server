//! The setup code in a file, for a system image that shows it to the owner in its own way.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Prints the code, and keeps it in a file that only we can read, if there should be one.
pub struct SetupCode {
    file: Option<PathBuf>,
    shown: bool,
}

impl SetupCode {
    /// A code that an earlier process left there is not valid any more.
    pub fn new(file: Option<PathBuf>) -> Self {
        let c = SetupCode { file, shown: false };
        c.remove();
        c
    }

    pub fn show(&mut self, code: &str) {
        println!("Setup code: {code}");
        self.shown = true;
        if let Some(f) = &self.file
            && let Err(e) = write(f, code)
        {
            gluur_core::log!("start: no setup code in {}: {e}", f.display());
        }
    }

    /// The setup is done.
    pub fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            println!("The setup code is no longer needed.");
        }
        self.remove();
    }

    fn remove(&self) {
        if let Some(f) = &self.file
            && let Err(e) = remove(f)
        {
            gluur_core::log!("start: cannot remove {}: {e}", f.display());
        }
    }
}

impl Drop for SetupCode {
    fn drop(&mut self) {
        self.remove();
    }
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// In one step, so that nobody reads half a code. A link with that name is replaced and not followed.
fn write(file: &Path, code: &str) -> io::Result<()> {
    let mut new = OsString::from(file);
    new.push(".new");
    let new = PathBuf::from(new);
    remove(&new)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    writeln!(f, "{code}")?;
    fs::rename(&new, file)
}
