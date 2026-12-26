//! The setup code. Normally the web role makes one at each start. If a system image shows it to the owner in a file, it must stay valid
//! until the owner uses it. Then we make it, keep it where only root can read it, and give it to the web role.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub struct SetupCode {
    /// Where the image finds it.
    file: Option<PathBuf>,
    /// Where it survives a restart.
    kept: PathBuf,
    code: Option<String>,
    shown: bool,
}

impl SetupCode {
    pub fn new(file: Option<PathBuf>, state: &Path) -> Self {
        let c = SetupCode {
            file,
            kept: state.join("setup-code"),
            code: None,
            shown: false,
        };
        // Until the web role says that it accepts the code.
        c.withdraw();
        c
    }

    /// What the web role must accept, if there is no user yet. `None`: it makes a code of its own.
    pub fn give(&mut self) -> Option<String> {
        self.file.as_ref()?;
        if self.code.is_none() {
            self.code = Some(read(&self.kept).unwrap_or_else(gluur_web::setup_code));
        }
        self.code.clone()
    }

    /// The web role waits for the setup with this code.
    pub fn show(&mut self, code: &str) {
        println!("Setup code: {code}");
        self.shown = true;
        let Some(file) = &self.file else { return };
        if self.code.as_deref() != Some(code) {
            gluur_core::log!("start: the web role has another setup code than ours");
            return self.withdraw();
        }
        // First where it survives: what the owner reads must still be right after a power cut.
        if read(&self.kept).as_deref() != Some(code)
            && let Err(e) = write(&self.kept, code)
        {
            gluur_core::log!(
                "start: the setup code changes at the next start, because it cannot be stored: {e}"
            );
        }
        if let Err(e) = write(file, code) {
            gluur_core::log!("start: no setup code in {}: {e}", file.display());
        }
    }

    /// There is a user.
    pub fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            println!("The setup code is no longer needed.");
        }
        self.withdraw();
        self.code = None;
        for f in [new_name(&self.kept), self.kept.clone()] {
            if let Err(e) = remove(&f) {
                gluur_core::log!("start: cannot remove {}: {e}", f.display());
            }
        }
    }

    fn withdraw(&self) {
        if let Some(f) = &self.file
            && let Err(e) = remove(f)
        {
            gluur_core::log!("start: cannot remove {}: {e}", f.display());
        }
    }
}

impl Drop for SetupCode {
    fn drop(&mut self) {
        self.withdraw();
    }
}

/// `None` if there is none, or if it is damaged.
fn read(file: &Path) -> Option<String> {
    let text = fs::read_to_string(file).ok()?;
    let code = text.strip_suffix('\n')?;
    gluur_web::is_setup_code(code).then(|| code.to_owned())
}

fn sync_folder(of: &Path) -> io::Result<()> {
    of.parent().map_or(Ok(()), |d| File::open(d)?.sync_all())
}

fn remove(file: &Path) -> io::Result<()> {
    match fs::remove_file(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r.and_then(|()| sync_folder(file)),
    }
}

fn new_name(file: &Path) -> PathBuf {
    let mut new = OsString::from(file);
    new.push(".new");
    new.into()
}

/// In one step, so that nobody finds half a code, also not after a power cut. A link with that name is replaced and not followed.
fn write(file: &Path, code: &str) -> io::Result<()> {
    let new = new_name(file);
    remove(&new)?;
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    writeln!(f, "{code}")?;
    f.sync_all()?;
    fs::rename(&new, file)?;
    sync_folder(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_power_cut_leaves_a_code_that_is_valid() {
        let dir = std::env::temp_dir().join(format!("gluur-setup-code-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (file, kept) = (dir.join("shown"), dir.join("setup-code"));
        // As if the power went: nothing is cleaned up, and what was in /run is gone.
        let cut = |c: SetupCode| {
            std::mem::forget(c);
            let _ = fs::remove_file(&file);
        };
        let start = || SetupCode::new(Some(file.clone()), &dir);

        // Before the web role accepted it nobody has seen it.
        let mut c = start();
        let first = c.give().unwrap();
        assert!(!file.exists() && !kept.exists());
        cut(c);

        let mut c = start();
        let code = c.give().unwrap();
        assert_ne!(code, first);
        c.show(&code);
        assert_eq!(
            (read(&file), read(&kept)),
            (Some(code.clone()), Some(code.clone()))
        );
        cut(c);

        // In the middle of writing, before the new name.
        fs::write(new_name(&kept), "ABCD-").unwrap();
        for _ in 0..3 {
            let mut c = start();
            assert_eq!(c.give(), Some(code.clone()));
            assert_eq!(
                c.give(),
                Some(code.clone()),
                "for a web role that starts again"
            );
            // Not there before the server takes it.
            assert!(!file.exists());
            c.show(&code);
            assert_eq!(read(&file), Some(code.clone()));
            cut(c);
        }

        // A web role with another code: better no file than a wrong one.
        let mut c = start();
        c.give();
        c.show(&code);
        c.show("ABCD-2345");
        assert!(!file.exists());
        assert_eq!(read(&kept), Some(code.clone()));
        cut(c);

        // The user was stored, and then the power went. The next web role has a user and says so.
        let mut c = start();
        c.give();
        c.hide();
        assert!(!file.exists() && !kept.exists() && !new_name(&kept).exists());
        assert_ne!(c.give(), Some(code), "it never comes back");
        cut(c);

        // Damaged: a new one, and the owner finds that.
        for bad in [
            "",
            "\n",
            "ABCD-2345\n",
            "abcd-efgh-jkmn\n",
            "ABCD-EFGH-JKMN",
        ] {
            fs::write(&kept, bad).unwrap();
            let mut c = start();
            let code = c.give().unwrap();
            c.show(&code);
            assert_eq!((read(&file), read(&kept)), (Some(code.clone()), Some(code)));
            cut(c);
        }

        // Without the option all is as before.
        fs::remove_file(&kept).unwrap();
        let mut c = SetupCode::new(None, &dir);
        assert_eq!(c.give(), None);
        c.show("ABCD-2345");
        assert!(!kept.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
