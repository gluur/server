//! The folder with the installed versions, and which of them runs.
//!
//! A new version is on trial until its server has started cleanly. If that does not happen in time, or if it ends or the device restarts too often, the one
//! before comes back. The version in the system image is always there as the last resort.
//!
//! On a device with two systems each one has such a folder of its own, see [`crate::systems`].
//!
//! Only the process that starts the versions writes here, apart from the update role, which adds folders.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::link::Info;
use crate::{Version, package, this};

/// How long a new version may take until it has started. Normally that is some seconds. A guard outside of the server restarts the device after
/// 15 minutes, so this must be shorter.
pub const TRIAL: Duration = Duration::from_secs(180);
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
    /// The folder is missing or damaged. Then the version of the image runs until the next start.
    damaged: bool,
}

const STATE: &str = "state.toml";

/// Replaces a file in one step that also survives a power cut.
pub(crate) fn save(folder: &Path, name: &str, data: &impl Serialize) -> io::Result<()> {
    #[cfg(test)]
    crate::tests::power()?;
    let new = folder.join(name).with_extension("new");
    let mut f = File::create(&new)?;
    let text = toml::to_string(data).map_err(io::Error::other)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    fs::rename(&new, folder.join(name))?;
    File::open(folder)?.sync_all()
}

/// Whether it is stored that this version stays, for other processes than the one that writes here. An error counts as no.
pub fn is_kept(folder: &Path, version: Version) -> bool {
    let read = || -> io::Result<bool> {
        let state = fs::read(folder.join(STATE))?;
        let state: State = toml::from_slice(&state).map_err(io::Error::other)?;
        if state.trial.is_some() || state.kept != Some(version) {
            return Ok(false);
        }
        // The new file has its name before the card has stored that. See `save`.
        File::open(folder)?.sync_all()?;
        Ok(true)
    };
    read().unwrap_or(false)
}

impl Versions {
    /// Without a state, or with one that nobody can read, the version of the system image counts. A folder that cannot be used must not keep
    /// the server from starting.
    pub fn open(folder: &Path) -> Self {
        let mut damaged = false;
        let read = fs::create_dir_all(folder);
        let state = match read.and_then(|()| fs::read(folder.join(STATE))) {
            Ok(s) => toml::from_slice(&s).unwrap_or_else(|_| {
                gluur_core::log!("start: {STATE} is damaged, so the version of the image runs");
                State::default()
            }),
            Err(e) if e.kind() == io::ErrorKind::NotFound && folder.is_dir() => State::default(),
            Err(e) => {
                gluur_core::log!(
                    "start: the folder of the versions cannot be used, so the version of the image runs: {e}"
                );
                damaged = true;
                State::default()
            }
        };
        let mut versions = Versions {
            folder: folder.to_owned(),
            state,
            damaged,
        };
        versions.forget_old();
        versions
    }

    /// The program in the system can become newer in another way than ours, for example with a package. Then it counts.
    fn forget_old(&mut self) {
        let old = |v: Version| v <= this();
        if self.state.kept.is_some_and(old) || self.state.trial.is_some_and(|t| old(t.version)) {
            gluur_core::log!("start: the system has a newer version than the installed one");
            self.must_change(State::default());
        }
    }

    fn save(&self, state: &State) -> io::Result<()> {
        save(&self.folder, STATE, state)
    }

    /// Only if it can be stored.
    fn change(&mut self, state: State) -> io::Result<()> {
        self.save(&state)?;
        self.state = state;
        Ok(())
    }

    /// Also if it cannot be stored. Then the next start decides the same again.
    fn must_change(&mut self, state: State) {
        if let Err(e) = self.save(&state) {
            gluur_core::log!("start: cannot store which version runs: {e}");
        }
        self.state = state;
    }

    fn is_there(&self, version: Version) -> bool {
        package::is_whole(&self.folder.join(version.to_string()), version)
    }

    /// The version to start now. A start of one on trial is written down before it happens.
    pub fn choose(&mut self) -> Chosen {
        if let Some(t) = self.state.trial {
            let v = t.version;
            if t.starts == 0 {
                gluur_core::log!("start: version {v} did not work");
            } else {
                let mut state = self.state.clone();
                state.trial = Some(Trial {
                    starts: t.starts - 1,
                    ..t
                });
                // If this cannot be stored, it could start for ever, so do not try it.
                if self.change(state).is_ok() && self.is_there(v) {
                    return self.chosen(Some(v), true);
                }
                gluur_core::log!(
                    "start: version {v} is damaged, or that it starts cannot be stored"
                );
            }
            self.failed();
        }
        if let Some(v) = self.state.kept
            && !self.is_there(v)
        {
            gluur_core::log!("start: version {v} is damaged, so the version of the image runs");
            self.must_change(State {
                failed: Some(v),
                ..State::default()
            });
        }
        self.chosen(self.state.kept, false)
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
                possible: !self.damaged,
                damaged: self.damaged,
                ..Info::default()
            },
        }
    }

    /// The version on trial does not work.
    pub fn failed(&mut self) {
        let mut state = self.state.clone();
        if let Some(t) = state.trial.take() {
            state.failed = Some(t.version);
        }
        self.must_change(state);
    }

    /// The version on trial works.
    pub fn keep(&mut self) -> io::Result<()> {
        let Some(t) = self.state.trial else {
            return Ok(());
        };
        self.change(State {
            before: Some(Before {
                version: self.state.kept,
            }),
            kept: Some(t.version),
            ..State::default()
        })
    }

    /// Tries this one at the next start. `false` if it is not there.
    pub fn try_version(&mut self, version: Version) -> io::Result<bool> {
        // One on trial can only be replaced by a newer one, and then it was good enough for that.
        self.keep()?;
        if !self.is_there(version) || self.state.kept == Some(version) {
            return Ok(false);
        }
        let starts = STARTS;
        self.change(State {
            trial: Some(Trial { version, starts }),
            failed: None,
            ..self.state.clone()
        })?;
        Ok(true)
    }

    /// Goes back to the version before. `false` if there is none.
    pub fn back(&mut self) -> io::Result<bool> {
        if self.state.trial.is_some() {
            self.change(State {
                trial: None,
                ..self.state.clone()
            })?;
            return Ok(true);
        }
        let Some(b) = self.state.before else {
            return Ok(false);
        };
        if b.version.is_some_and(|v| !self.is_there(v)) {
            return Ok(false);
        }
        // The owner may come here again.
        self.change(State {
            before: Some(Before {
                version: self.state.kept,
            }),
            kept: b.version,
            ..State::default()
        })?;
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
        let mut vs = Versions::open(&dir.0);
        let c = vs.choose();
        (vs, c)
    }

    fn installed(name: &str) -> (Dir, Versions) {
        let dir = Dir::new();
        add(&dir, name);
        let mut vs = Versions::open(&dir.0);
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
        vs.choose();
        vs.failed();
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
        let c = vs.choose();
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

    /// As when the partition with the versions is missing, or can only be read.
    #[test]
    fn a_folder_that_cannot_be_used_leads_to_the_image() {
        let (dir, _) = installed("1.0.0");
        let file = dir.0.join("1.0.0/gluur");
        for folder in [
            Path::new("/dev/null/versions"),
            &file,
            Path::new("/proc/versions"),
        ] {
            let mut vs = Versions::open(folder);
            for _ in 0..3 {
                let c = vs.choose();
                assert_eq!((c.program, c.info.version), (None, this()));
                assert_eq!((c.info.possible, c.info.damaged), (false, true));
                vs.failed();
            }
            assert!(!vs.back().unwrap());
            assert!(!vs.try_version(v("1.0.0")).unwrap());
        }
        // A folder in the way of the new state: nothing can be stored, also not for root.
        fs::create_dir(dir.0.join("state.new")).unwrap();
        for _ in 0..3 {
            let c = next(&dir).1;
            assert_eq!((c.program, c.info.trial), (None, false));
        }
        fs::remove_dir(dir.0.join("state.new")).unwrap();
        let mut vs = next(&dir).0;
        fs::create_dir(dir.0.join("state.new")).unwrap();
        assert!(vs.keep().is_err());
        assert!(vs.state.trial.is_some(), "it can still be kept later");
        assert!(!is_kept(&dir.0, v("1.0.0")));
        fs::remove_dir(dir.0.join("state.new")).unwrap();
        vs.keep().unwrap();
        assert!(is_kept(&dir.0, v("1.0.0")));
        assert!(!is_kept(&dir.0, v("1.0.1")));
        fs::write(dir.0.join(STATE), "damaged").unwrap();
        assert!(!is_kept(&dir.0, v("1.0.0")));
    }
}
