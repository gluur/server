//! The folder with the installed versions, and which of them runs.
//!
//! A new version is on trial until somebody uses it. If that does not happen in time, or if it ends or the device restarts too often, the one
//! before comes back. The version in the system image is always there as the last resort.
//!
//! Only the process that starts the versions writes here, apart from the update role, which adds folders.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::link::Info;
use crate::{Version, package, this};

/// How long somebody has to open the page of a new version.
pub const TRIAL: Duration = Duration::from_secs(600);
/// How often a version on trial may start: once more, in case the power goes at a bad moment.
const STARTS: u32 = 2;

/// `None` is always the version in the system image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct State {
    kept: Option<Version>,
    /// Where the owner can go back to.
    before: Option<Before>,
    trial: Option<Trial>,
    /// Shown to the owner until the next update.
    failed: Option<Version>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Before {
    version: Option<Version>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Trial {
    version: Version,
    /// How often it may still start.
    starts: u32,
}

/// What to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    /// `None`: the program in the system image.
    pub program: Option<PathBuf>,
    pub info: Info,
}

pub struct Versions {
    folder: PathBuf,
    state: State,
}

const STATE: &str = "state.toml";

impl Versions {
    /// Without a state, or with one that nobody can read, the version of the system image counts.
    pub fn open(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let state = match fs::read_to_string(folder.join(STATE)) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|_| {
                gluur_core::log!("start: {STATE} is damaged, so the version of the image runs");
                State::default()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::default(),
            Err(e) => return Err(e),
        };
        Ok(Versions {
            folder: folder.to_owned(),
            state,
        })
    }

    /// Replaces the state in one step that also survives a power cut.
    fn save(&self) -> io::Result<()> {
        let new = self.folder.join("state.new");
        let mut f = File::create(&new)?;
        let text = toml::to_string(&self.state).map_err(io::Error::other)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        fs::rename(&new, self.folder.join(STATE))?;
        File::open(&self.folder)?.sync_all()
    }

    fn is_there(&self, version: Version) -> bool {
        package::is_whole(&self.folder.join(version.to_string()), version)
    }

    /// The version to start now. A start of one on trial is written down before it happens.
    pub fn choose(&mut self) -> io::Result<Chosen> {
        if let Some(t) = &mut self.state.trial {
            if t.starts == 0 {
                let v = t.version;
                gluur_core::log!("start: version {v} did not work");
                self.failed()?;
            } else {
                t.starts -= 1;
                let v = t.version;
                // If this cannot be stored, it could start for ever, so do not try it.
                if self.save().is_ok() && self.is_there(v) {
                    return Ok(self.chosen(Some(v), true));
                }
                gluur_core::log!("start: version {v} is damaged");
                self.failed()?;
            }
        }
        if let Some(v) = self.state.kept
            && !self.is_there(v)
        {
            gluur_core::log!("start: version {v} is damaged, so the version of the image runs");
            self.state = State {
                failed: Some(v),
                ..State::default()
            };
            self.save()?;
        }
        Ok(self.chosen(self.state.kept, false))
    }

    fn chosen(&self, version: Option<Version>, trial: bool) -> Chosen {
        let name = |v: Option<Version>| v.unwrap_or_else(this);
        let before = if trial {
            Some(self.state.kept)
        } else {
            self.state.before.map(|b| b.version)
        };
        let before = before.filter(|b| b.is_none_or(|v| self.is_there(v)));
        let folder = |v: Version| self.folder.join(v.to_string()).join(package::PROGRAM);
        Chosen {
            program: version.map(folder),
            info: Info {
                version: name(version),
                before: before.map(name),
                failed: self.state.failed,
                trial,
                possible: true,
            },
        }
    }

    /// The version on trial does not work.
    pub fn failed(&mut self) -> io::Result<()> {
        if let Some(t) = self.state.trial.take() {
            self.state.failed = Some(t.version);
        }
        self.save()
    }

    /// The version on trial works.
    pub fn keep(&mut self) -> io::Result<()> {
        let Some(t) = self.state.trial.take() else {
            return Ok(());
        };
        self.state = State {
            before: Some(Before {
                version: self.state.kept,
            }),
            kept: Some(t.version),
            ..State::default()
        };
        self.save()
    }

    /// Tries this one at the next start. `false` if it is not there.
    pub fn try_version(&mut self, version: Version) -> io::Result<bool> {
        // One on trial can only be replaced by a newer one, and then it was good enough for that.
        self.keep()?;
        if !self.is_there(version) || self.state.kept == Some(version) {
            return Ok(false);
        }
        let starts = STARTS;
        self.state.trial = Some(Trial { version, starts });
        self.state.failed = None;
        self.save()?;
        Ok(true)
    }

    /// Goes back to the version before. `false` if there is none.
    pub fn back(&mut self) -> io::Result<bool> {
        if self.state.trial.take().is_some() {
            self.save()?;
            return Ok(true);
        }
        let Some(b) = self.state.before else {
            return Ok(false);
        };
        if b.version.is_some_and(|v| !self.is_there(v)) {
            return Ok(false);
        }
        // The owner may come here again.
        self.state = State {
            before: Some(Before {
                version: self.state.kept,
            }),
            kept: b.version,
            ..State::default()
        };
        self.save()?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::tests::{Dir, add};

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    /// What a new start would choose, as after a power cut.
    fn next(dir: &Dir) -> (Versions, Chosen) {
        let mut vs = Versions::open(&dir.0).unwrap();
        let c = vs.choose().unwrap();
        (vs, c)
    }

    fn installed(name: &str) -> (Dir, Versions) {
        let dir = Dir::new();
        add(&dir, name);
        let mut vs = Versions::open(&dir.0).unwrap();
        assert!(vs.try_version(v(name)).unwrap());
        (dir, vs)
    }

    #[test]
    fn without_updates_the_image_runs() {
        let dir = Dir::new();
        let (mut vs, c) = next(&dir);
        assert_eq!(c.program, None);
        assert_eq!(
            (c.info.version, c.info.before, c.info.trial),
            (this(), None, false)
        );
        assert!(!vs.back().unwrap());
        assert!(!vs.try_version(v("9.9.9")).unwrap());
        vs.keep().unwrap();
        assert_eq!(next(&dir).1, c);
    }

    #[test]
    fn a_used_version_stays_and_the_owner_can_go_back_and_forth() {
        let (dir, _) = installed("1.0.0");
        let (mut vs, c) = next(&dir);
        assert_eq!(c.program, Some(dir.0.join("1.0.0/gluur")));
        assert_eq!((c.info.trial, c.info.before), (true, Some(this())));
        vs.keep().unwrap();
        for _ in 0..5 {
            let c = next(&dir).1;
            assert_eq!((c.info.version, c.info.trial), (v("1.0.0"), false));
        }
        assert!(next(&dir).0.back().unwrap());
        let (mut vs, c) = next(&dir);
        assert_eq!((c.program, c.info.before), (None, Some(v("1.0.0"))));
        assert!(vs.back().unwrap());
        assert_eq!(next(&dir).1.info.version, v("1.0.0"));
    }

    #[test]
    fn a_version_that_nobody_uses_goes_away() {
        let (dir, _) = installed("1.0.0");
        for _ in 0..STARTS {
            assert!(next(&dir).1.info.trial);
        }
        let c = next(&dir).1;
        assert_eq!((c.program, c.info.failed), (None, Some(v("1.0.0"))));
        // At once, when that is known.
        let (dir, mut vs) = installed("1.0.0");
        vs.choose().unwrap();
        vs.failed().unwrap();
        assert_eq!(next(&dir).1.program, None);
        // And when the owner gives up.
        let (dir, _) = installed("1.0.0");
        let mut vs = next(&dir).0;
        assert!(vs.back().unwrap());
        assert_eq!(next(&dir).1.info.version, this());
    }

    #[test]
    fn it_goes_back_to_the_version_that_was_used() {
        let (dir, _) = installed("1.0.0");
        next(&dir).0.keep().unwrap();
        let folder = dir.0.join("1.0.0");
        let copy = Dir::new();
        for f in ["gluur", package::LIST] {
            fs::copy(folder.join(f), copy.0.join(f)).unwrap();
        }
        add(&dir, "1.1.0");
        // The helper removed it, as if another version ran.
        fs::create_dir(&folder).unwrap();
        for f in ["gluur", package::LIST] {
            fs::copy(copy.0.join(f), folder.join(f)).unwrap();
        }
        let mut vs = next(&dir).0;
        assert!(vs.try_version(v("1.1.0")).unwrap());
        assert_eq!(next(&dir).1.info.before, Some(v("1.0.0")));
        next(&dir);
        let c = next(&dir).1;
        assert_eq!(
            (c.info.version, c.info.failed),
            (v("1.0.0"), Some(v("1.1.0")))
        );
    }

    #[test]
    fn damage_leads_to_the_image() {
        let (dir, mut vs) = installed("1.0.0");
        fs::write(dir.0.join("1.0.0/gluur"), "broken").unwrap();
        let c = vs.choose().unwrap();
        assert_eq!((c.program, c.info.failed), (None, Some(v("1.0.0"))));

        let (dir, mut vs) = installed("1.0.0");
        vs.keep().unwrap();
        fs::remove_file(dir.0.join("1.0.0/gluur")).unwrap();
        assert_eq!(next(&dir).1.program, None);

        let (dir, _) = installed("1.0.0");
        for text in ["", "kept = 3", "\0", "kept = \"../../bin\""] {
            fs::write(dir.0.join(STATE), text).unwrap();
            assert_eq!(next(&dir).1.program, None, "{text}");
        }
    }
}
