//! Two complete systems on the card: when to start the other one, whether it stays, and what to tell the owner.
//!
//! A new system starts once, on trial. It stays when its server has started cleanly. If not, the next start uses the one before, whatever happened
//! to the new one: the boot loader has forgotten the trial already before it began. So the way back needs nothing from the new system.
//!
//! The mark of the boot loader counts. The notes in `systems.toml` only say what the owner sees, and whether the other system is whole. When
//! both change, the order is such that a power cut in between is safe; the tests cut the power at each step.
//!
//! Each system keeps its own installed versions of the server, in the folders `a` and `b`. So a new system begins with its own server, which
//! is never older than what ran before, and the one before comes back with exactly the server that it had.

use std::fmt::Display;
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::{How, Mark, Slot, TwoSystems};
use rustix::fs::FlockOperation;
use serde::{Deserialize, Serialize};

use crate::package::Problem;
use crate::versions::save;
use crate::{Version, this};

const NOTES: &str = "systems.toml";
/// How long one process waits until the other one has changed the notes.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 5000 });

/// Why a system did not stay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// It was written, but never started: the power was gone, or the card could not store that it should start.
    Never,
    /// Its server never ran.
    Start,
    /// The device restarted before its server was ready: a crash, or the power was gone.
    Restart,
    /// Its server was not ready in time. The name is from when somebody had to use it, and older versions must be able to read this.
    Unused,
    /// Its server ended.
    Ended,
    /// It was in use already, and then it could not be started any more.
    Later,
    /// It works, but the card could not store that.
    Storage,
    /// The version in it is not the one that the update said.
    Wrong,
    /// It is not lost: the boot loader could not store that this is a trial, so it starts later. This is never in the notes.
    Waits,
}

impl Why {
    pub const ALL: [Why; 9] = [
        Why::Never,
        Why::Start,
        Why::Restart,
        Why::Unused,
        Why::Ended,
        Why::Later,
        Why::Storage,
        Why::Wrong,
        Why::Waits,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Why::Never => "never",
            Why::Start => "start",
            Why::Restart => "restart",
            Why::Unused => "unused",
            Why::Ended => "ended",
            Why::Later => "later",
            Why::Storage => "storage",
            Why::Wrong => "wrong",
            Why::Waits => "waits",
        }
    }

    /// The word for programs outside. Nothing here is stored or read by another version, so it can say what is meant.
    pub fn outside(self) -> &'static str {
        match self {
            Why::Unused => "timeout",
            other => other.name(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failed {
    pub version: Version,
    pub why: Why,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Notes {
    /// The version of each system, if it is whole and was in use.
    a: Option<Version>,
    b: Option<Version>,
    /// Shown to the owner until the next update.
    failed: Option<Failed>,
    trial: Option<Trial>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Trial {
    /// `a` or `b`.
    slot: String,
    version: Version,
    /// What to say if it does not stay.
    why: Why,
    /// When its server started for the first time, in seconds since the start of the device.
    began: Option<u64>,
}

/// What runs now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub slot: Slot,
    /// `None`: it cannot be read. Then no system can be installed, because nobody could say whether it is newer.
    pub version: Option<Version>,
    /// The system to which the owner can go back.
    pub before: Option<Version>,
    pub failed: Option<Failed>,
    /// How long this one is still on trial.
    pub trial: Option<Duration>,
    /// Nobody chose this one: the kept one could not be started. It stays if somebody uses it, but nothing happens if nobody does, because
    /// there is nothing better to start.
    pub unchosen: bool,
}

pub struct Systems {
    board: Box<dyn TwoSystems>,
    folder: PathBuf,
}

fn log(what: impl Display) {
    gluur_core::log!("start: {what}");
}

/// Seconds since the start of the device. The other clock may be wrong or change.
fn uptime() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    t.tv_sec.try_into().unwrap_or(0)
}

impl Systems {
    /// `folder` is the one of the versions.
    pub fn new(board: Box<dyn TwoSystems>, folder: &Path) -> Self {
        Systems {
            board,
            folder: folder.to_owned(),
        }
    }

    /// Where this system keeps its versions of the server.
    pub fn versions(&self) -> PathBuf {
        self.folder.join(self.board.start().running.name())
    }

    /// Without the notes, or when nobody can read them, the mark alone counts.
    fn notes(&self) -> Notes {
        let text = std::fs::read(self.folder.join(NOTES)).unwrap_or_default();
        toml::from_slice(&text).unwrap_or_else(|_| {
            log(format!("{NOTES} is damaged"));
            Notes::default()
        })
    }

    fn save(&self, notes: &Notes) -> io::Result<()> {
        save(&self.folder, NOTES, notes)
    }

    /// The process that starts the versions and the one that hands out the places both change the notes, and each must see what the other one
    /// did. An error: the other one does not let go in time. Without this file, the notes cannot be stored either.
    fn lock(&self) -> io::Result<Option<File>> {
        self.lock_within(PATIENCE)
    }

    fn lock_within(&self, patience: Duration) -> io::Result<Option<File>> {
        let mut o = std::fs::OpenOptions::new();
        // Who can open it can also hold it, so no role may do that.
        let f = o.write(true).create(true).truncate(false).mode(0o600);
        let Ok(f) = f.open(self.folder.join("systems.lock")) else {
            return Ok(None);
        };
        let end = Instant::now() + patience;
        loop {
            match rustix::fs::flock(&f, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(Some(f)),
                Err(e) if Instant::now() > end => return Err(e.into()),
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn try_save(&self, notes: &Notes) {
        if let Err(e) = self.save(notes) {
            log(format!("cannot note how the update went: {e}"));
        }
    }

    fn version(&self) -> Option<Version> {
        let v = self.board.version();
        v.ok().and_then(|v| v.trim().parse().ok())
    }

    /// Whether this start is on trial and not kept yet.
    fn is_on_trial(&self, notes: &Notes) -> bool {
        let s = self.board.start();
        if s.how == How::Other {
            return false;
        }
        let tried = s.how == How::Trial
            || notes
                .trial
                .as_ref()
                .is_some_and(|t| t.slot == s.running.name());
        // With a damaged mark the boot loader may have started the new one without knowing that this is a trial. Nobody knows whether it was
        // kept, and then it is safe to say that it was not.
        tried && self.board.mark().map_or(true, |m| m.kept != s.running)
    }

    /// Whether the card has stored that this system stays, for other processes than the one that stores it. While that one is at it, and when nobody
    /// can say it, this is `false`.
    pub fn is_kept(&self) -> bool {
        // `keep` can still take back what it has just written.
        let Ok(Some(_lock)) = self.lock_within(Duration::ZERO) else {
            return false;
        };
        !self.is_on_trial(&self.notes())
    }

    /// Whether this one runs only because the kept one does not start, and nobody has used it yet.
    fn is_unchosen(&self, notes: &Notes) -> bool {
        let s = self.board.start();
        let kept = self.board.mark().map(|m| m.kept == s.running);
        // Without a mark, the boot loader takes A as the kept one, and then only it can say that this is not so.
        !self.is_on_trial(notes) && !kept.unwrap_or(s.how != How::Other)
    }

    /// Whether the system on trial is not what the update said. That is a mistake in the making of a release.
    pub fn is_wrong(&self) -> bool {
        let trial = self.notes().trial;
        let said = trial.filter(|t| t.slot == self.board.start().running.name());
        said.is_some_and(|t| self.version() != Some(t.version))
    }

    /// Called when the server starts, before anything else: finds out what the last start meant, and puts a damaged mark right.
    pub fn begin(&mut self, trial_time: Duration) -> Status {
        let start = self.board.start();
        let version = self.version();
        if version.is_none() {
            log("the version of the system is not known, so only the server can be updated");
        }
        let old = self.notes();
        let mut notes = old.clone();
        let trial = self.is_on_trial(&old);
        let unchosen = self.is_unchosen(&old);
        let mut waits = false;
        // What should start next time, as long as nobody decides anything.
        let good = if trial {
            start.running.other()
        } else {
            start.running
        };
        match self.board.mark() {
            // The mark stays: perhaps the other one starts next time.
            _ if unchosen => {
                log("the system that should run could not be started, so this one runs");
                if let Some(version) = *notes.whole(start.running.other()) {
                    let why = Why::Later;
                    notes.failed = Some(Failed { version, why });
                }
            }
            Ok(m) if m.kept == good && !(m.once && trial) => {
                waits = m.once;
                // With `once` a new system still waits for the restart of the device.
                if !trial && !m.once {
                    notes.settle(start.running);
                }
            }
            m => {
                match m {
                    Err(e) => log(format!("cannot read which system starts: {e}")),
                    Ok(_) => log("the boot loader did not forget the trial"),
                }
                if !trial {
                    notes.settle(start.running);
                    // The other one is newer: this is not what the owner chose.
                    let lost = *notes.whole(start.running.other());
                    let lost = lost.filter(|b| version.is_some_and(|v| *b > v));
                    if let Some(version) = lost {
                        let why = Why::Later;
                        notes.failed = Some(Failed { version, why });
                    }
                }
                let kept = good;
                if let Err(e) = self.board.set_mark(Mark { kept, once: false }) {
                    log(format!("cannot store which system starts: {e}"));
                }
            }
        }
        let mut left = None;
        if trial {
            let now = uptime();
            let t = notes
                .trial
                .take()
                .filter(|t| t.slot == start.running.name());
            let mut t = t.unwrap_or(Trial {
                slot: start.running.name().into(),
                version: version.unwrap_or_else(this),
                why: Why::Start,
                began: None,
            });
            // Another start of the server alone does not begin a new trial.
            let began = *t.began.get_or_insert(now);
            t.why = match t.why {
                Why::Never | Why::Start => Why::Restart,
                w => w,
            };
            let gone = Duration::from_secs(now.saturating_sub(began));
            left = Some(trial_time.saturating_sub(gone));
            notes.trial = Some(t);
        } else if !unchosen {
            *notes.whole(start.running) = version;
            // It starts again after all.
            let again = |f: &Failed| f.why == Why::Later && Some(f.version) == version;
            notes.failed = notes.failed.filter(|f| !again(f));
            if start.how == How::Trial {
                // Perhaps the server ended before it could say that.
                self.tell_guard();
            }
        }
        if notes != old {
            self.try_save(&notes);
        }
        let before = *notes.whole(start.running.other());
        if waits && let Some(t) = &notes.trial {
            log("the boot loader could not start the new system yet");
            let (version, why) = (t.version, Why::Waits);
            notes.failed = Some(Failed { version, why });
        }
        Status {
            slot: start.running,
            version,
            before,
            failed: notes.failed,
            trial: left,
            unchosen,
        }
    }

    fn tell_guard(&mut self) {
        if let Err(e) = self.board.stays() {
            log(format!(
                "cannot tell the guard that the system stays, so it may restart the device once: {e}"
            ));
        }
    }

    /// The system on trial has started, or somebody uses the one that nobody chose, so it stays. After an error it is gone at the next restart, and this can be tried again.
    pub fn keep(&mut self) -> io::Result<()> {
        // The mark is what counts. Without the lock, the next start puts the notes right.
        let lock = self.lock();
        let mut notes = self.notes();
        let trial = self.is_on_trial(&notes);
        if !trial && !self.is_unchosen(&notes) {
            if self.board.start().how == How::Trial {
                // The card has stored it already, although it said that it had not.
                self.tell_guard();
            }
            return Ok(());
        }
        let kept = self.board.start().running;
        if let Err(e) = self.board.set_mark(Mark { kept, once: false }) {
            if trial {
                self.leave(Why::Storage, lock.is_ok());
            }
            return Err(e);
        }
        if trial {
            self.tell_guard();
        }
        // If the power goes here, the next start does the same.
        notes.settle(kept);
        *notes.whole(kept) = self.version();
        if lock.is_ok() {
            self.try_save(&notes);
        }
        Ok(())
    }

    /// The system on trial does not stay. The device must restart after this, but only with `true`: otherwise the card cannot store that the other
    /// one should start, and this one would start again and again.
    pub fn give_up(&mut self, why: Why) -> bool {
        let lock = self.lock();
        self.leave(why, lock.is_ok())
    }

    fn leave(&mut self, why: Why, save: bool) -> bool {
        let mut notes = self.notes();
        // That it was not ready in time is no reason if something else was wrong before.
        let known = |t: &Trial| !matches!(t.why, Why::Never | Why::Start | Why::Restart);
        if let Some(t) = &mut notes.trial
            && save
            && !(why == Why::Unused && known(t))
        {
            t.why = why;
            self.try_save(&notes);
        }
        self.mark_other().is_ok()
    }

    /// Makes sure that the other system starts next time.
    fn mark_other(&mut self) -> io::Result<()> {
        let other = Mark {
            kept: self.board.start().running.other(),
            once: false,
        };
        // If this is no trial for the boot loader, it did not find the mark that we find. So write it again, to the other place.
        let known = self.board.start().how == How::Trial;
        if known && self.board.mark().is_ok_and(|m| m == other) {
            return Ok(());
        }
        self.board.set_mark(other)
    }

    /// Opens the places of the system that does not run, for parts of these sizes. From now on that system is not whole, and nobody can go
    /// back to it.
    pub fn open_other(&mut self, sizes: [u64; 2]) -> Result<[File; 2], Problem> {
        let storage = |e: io::Error| {
            gluur_core::log!("update: {e}");
            Problem::Storage
        };
        let _lock = self.lock().map_err(storage)?;
        let running = self.board.start().running;
        // Otherwise the other one is what starts next time, and must not be touched.
        let mark = self.board.mark().map_err(storage)?;
        if mark.kept != running || mark.once {
            return Err(Problem::Trial);
        }
        let mut files = self.board.open_other().map_err(storage)?;
        for (f, size) in files.iter_mut().zip(sizes) {
            let place = f.seek(SeekFrom::End(0)).map_err(storage)?;
            f.seek(SeekFrom::Start(0)).map_err(storage)?;
            if size > place {
                return Err(Problem::Large);
            }
        }
        let mut notes = self.notes();
        *notes.whole(running.other()) = None;
        notes.trial = None;
        self.save(&notes).map_err(storage)?;
        // Its versions of the server would be older than the new system.
        match std::fs::remove_dir_all(self.folder.join(running.other().name())) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(storage(e)),
            _ => Ok(files),
        }
    }

    /// The next start of the device tries the system that was just written. No process that may have its places open can be left now.
    pub fn try_other(&mut self, version: Version) -> io::Result<()> {
        self.try_once(self.notes(), version)
    }

    fn try_once(&mut self, mut notes: Notes, version: Version) -> io::Result<()> {
        let kept = self.board.start().running;
        if self.board.mark()? != (Mark { kept, once: false }) {
            return Err(io::Error::other("this system is not kept yet"));
        }
        // What was wrong before is over.
        notes.failed = None;
        let trial = |why| Trial {
            slot: kept.other().name().into(),
            version,
            why,
            began: None,
        };
        notes.trial = Some(trial(Why::Never));
        self.save(&notes)?;
        self.board.set_mark(Mark { kept, once: true })?;
        notes.trial = Some(trial(Why::Start));
        self.try_save(&notes);
        Ok(())
    }

    /// Goes back to the system before, after a restart of the device. `false` if there is none.
    ///
    /// That one is on trial too: it worked once, but if it does not any more, this one comes back. No process that may have its places
    /// open can be left now.
    pub fn back(&mut self) -> io::Result<bool> {
        let mut notes = self.notes();
        if self.is_on_trial(&notes) {
            self.mark_other()?;
            // The owner gives up, so there is nothing to explain.
            notes.trial = None;
            self.try_save(&notes);
            return Ok(true);
        }
        let other = self.board.start().running.other();
        let Some(before) = *notes.whole(other) else {
            return Ok(false);
        };
        self.try_once(notes, before)?;
        Ok(true)
    }

    pub fn restart(&mut self) -> io::Result<()> {
        self.board.restart()
    }
}

impl Notes {
    fn whole(&mut self, slot: Slot) -> &mut Option<Version> {
        match slot {
            Slot::A => &mut self.a,
            Slot::B => &mut self.b,
        }
    }

    /// The system in `running` runs, and not on trial. So a trial has ended, one way or the other.
    fn settle(&mut self, running: Slot) {
        let Some(t) = self.trial.take() else { return };
        if t.slot != running.name() {
            let (version, why) = (t.version, t.why);
            self.failed = Some(Failed { version, why });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::tests::{Dir, With, our_key, system};
    use crate::package::{Device, Installed, install};
    use crate::tests::{cut_power_after, power};
    use board_sim::systems::{
        self as sim, SimSystems, boot, image, kernel, make, mark_file, stays_file, stuck_file,
    };
    use gluur_core::board::Start;
    use std::fs;
    use std::io::Read;

    const TIME: Duration = Duration::from_secs(600);

    fn v(s: &str) -> Version {
        s.parse().unwrap()
    }

    thread_local! {
        /// What a power cut in the middle of writing the mark leaves.
        static CUT: std::cell::Cell<Cut> = const { std::cell::Cell::new(Cut::Before) };
    }

    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Cut {
        Before,
        /// One copy is damaged.
        Torn,
        /// That must not happen, but a whole system starts even then.
        Gone,
    }

    /// The simulated card, but storing the mark needs power.
    struct Board(SimSystems, PathBuf);
    impl TwoSystems for Board {
        fn start(&self) -> Start {
            self.0.start()
        }
        fn version(&self) -> io::Result<String> {
            self.0.version()
        }
        fn mark(&self) -> io::Result<Mark> {
            self.0.mark()
        }
        fn set_mark(&mut self, mark: Mark) -> io::Result<()> {
            power().inspect_err(|_| match CUT.get() {
                Cut::Before => {}
                Cut::Torn => sim::tear_mark(&self.1).unwrap(),
                Cut::Gone => fs::write(mark_file(&self.1), "gone").unwrap(),
            })?;
            self.0.set_mark(mark)
        }
        fn open_other(&self) -> io::Result<[File; 2]> {
            self.0.open_other()
        }
        fn stays(&mut self) -> io::Result<()> {
            self.0.stays()
        }
        fn restart(&mut self) -> io::Result<()> {
            self.0.restart()
        }
    }

    /// Each part of the upload that is written needs power too.
    struct Upload<'a>(&'a [u8]);
    impl Read for Upload<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            power()?;
            let n = to.len().min(20_000);
            self.0.read(&mut to[..n])
        }
    }

    struct Card {
        card: Dir,
        notes: Dir,
    }

    impl Card {
        fn new() -> Self {
            let (card, notes) = (Dir::new(), Dir::new());
            make(&card.0, "1.0.0", b"the server of 1.0.0").unwrap();
            Card { card, notes }
        }

        fn systems(&self) -> Systems {
            let board = Board(SimSystems::open(&self.card.0).unwrap(), self.card.0.clone());
            Systems::new(Box::new(board), &self.notes.0)
        }

        /// Starts the device, and its server.
        fn start(&self) -> (Systems, Status) {
            boot(&self.card.0).unwrap();
            let mut s = self.systems();
            let status = s.begin(TIME);
            // It is always a whole system, and the version belongs to it.
            let program = fs::read(sim::program_file(&self.card.0)).unwrap();
            let version = status.version.unwrap();
            assert_eq!(program, format!("the server of {version}").into_bytes());
            (s, status)
        }

        fn version(&self) -> Version {
            self.start().1.version.unwrap()
        }

        fn install(&self, s: &mut Systems, version: &str) -> Result<(), Problem> {
            let system_now = s.version();
            let program = format!("the server of {version}");
            let u = system(
                version,
                "9.0.0",
                &kernel(),
                &image(version, program.as_bytes()),
            );
            let device = Device {
                keys: &[our_key()],
                board: "sim",
                server: v("0.0.1"),
                system: system_now,
                versions: &s.versions(),
                retired: &[],
                wanted: None,
            };
            let open = |sizes| s.open_other(sizes);
            let done = install(&mut Upload(&u), &device, &mut With(open, &self.notes.0))?;
            assert_eq!(done, Installed::System(v(version)));
            s.try_other(v(version)).map_err(|_| Problem::Storage)
        }

        /// A device on which 2.0.0 is on trial.
        fn on_trial() -> (Self, Systems, Status) {
            let c = Card::new();
            let (mut s, _) = c.start();
            c.install(&mut s, "2.0.0").unwrap();
            let (s, status) = c.start();
            assert!(status.trial.is_some());
            (c, s, status)
        }

        fn write(&self, name: &str, data: &[u8]) {
            fs::write(self.card.0.join(name), data).unwrap();
        }

        /// Overwrites the beginning of a kernel or a system.
        fn spoil(&self, name: &str) {
            use std::os::unix::fs::FileExt;
            let f = fs::OpenOptions::new()
                .write(true)
                .open(self.card.0.join(name));
            f.unwrap().write_all_at(&[0; 100], 0).unwrap();
        }
    }

    #[test]
    fn a_used_system_stays_and_the_owner_can_go_back_and_forth() {
        let c = Card::new();
        let (mut s, status) = c.start();
        let first = Status {
            slot: Slot::A,
            version: Some(v("1.0.0")),
            before: None,
            failed: None,
            trial: None,
            unchosen: false,
        };
        assert_eq!(status, first);
        assert!(!s.back().unwrap());
        s.keep().unwrap();
        // The other system may have old versions of the server.
        fs::create_dir(c.notes.0.join("b")).unwrap();
        c.install(&mut s, "2.0.0").unwrap();
        assert!(!c.notes.0.join("b").exists());
        // A start of the server alone changes nothing.
        let waits = Some(Failed {
            version: v("2.0.0"),
            why: Why::Waits,
        });
        assert_eq!(
            c.systems().begin(TIME),
            Status {
                failed: waits,
                ..first
            }
        );

        let (mut s, status) = c.start();
        assert_eq!((status.slot, status.version), (Slot::B, Some(v("2.0.0"))));
        assert_eq!(status.before, Some(v("1.0.0")));
        assert!(status.trial.unwrap() > TIME - Duration::from_secs(5));
        assert_eq!(s.versions(), c.notes.0.join("b"));
        cut_power_after(Some(0));
        assert!(s.keep().is_err());
        cut_power_after(None);
        assert!(!c.systems().is_kept());
        s.keep().unwrap();
        let busy = s.lock().unwrap();
        assert!(!c.systems().is_kept(), "it may not be over yet");
        drop(busy);
        assert!(c.systems().is_kept());
        s.keep().unwrap();
        for _ in 0..3 {
            let status = c.start().1;
            assert_eq!((status.version, status.trial), (Some(v("2.0.0")), None));
            assert_eq!((status.before, status.failed), (Some(v("1.0.0")), None));
        }
        for (to, from) in [("1.0.0", "2.0.0"), ("2.0.0", "1.0.0")] {
            assert!(c.start().0.back().unwrap());
            let (mut s, status) = c.start();
            assert_eq!(
                (status.version, status.before),
                (Some(v(to)), Some(v(from)))
            );
            // That one could have been damaged since then.
            assert!(status.trial.is_some());
            s.keep().unwrap();
            assert_eq!(c.version(), v(to));
        }
        // The next update goes to the other place again.
        let (mut s, _) = c.start();
        c.install(&mut s, "3.0.0").unwrap();
        assert_eq!(c.start().1.slot, Slot::A);
    }

    #[test]
    fn a_system_that_nobody_uses_goes_away_and_the_owner_hears_why() {
        for (why, say) in [
            (Why::Restart, None),
            (Why::Unused, Some(Why::Unused)),
            (Why::Ended, Some(Why::Ended)),
        ] {
            let (c, mut s, _) = Card::on_trial();
            if let Some(w) = say {
                s.give_up(w);
            }
            for _ in 0..3 {
                let status = c.start().1;
                assert_eq!((status.version, status.trial), (Some(v("1.0.0")), None));
                let version = v("2.0.0");
                assert_eq!(status.failed, Some(Failed { version, why }));
                assert_eq!(status.before, None, "it did not work, so nobody goes there");
            }
            // Until the next update.
            c.install(&mut c.start().0, "2.0.1").unwrap();
            assert_eq!(c.start().1.failed, None);
        }
        // The owner gives up.
        let (c, mut s, _) = Card::on_trial();
        assert!(s.back().unwrap());
        let status = c.start().1;
        assert_eq!((status.version, status.failed), (Some(v("1.0.0")), None));
    }

    /// The kernel cannot be loaded, or it finds no system.
    #[test]
    fn a_system_that_does_not_start_goes_away() {
        for part in ["b.kernel", "b.system"] {
            let c = Card::new();
            c.install(&mut c.start().0, "2.0.0").unwrap();
            c.spoil(part);
            let status = c.start().1;
            assert_eq!(status.version, Some(v("1.0.0")));
            assert_eq!(status.failed.map(|f| f.why), Some(Why::Start));
        }
        // It could not even be told to start.
        let c = Card::new();
        let (mut s, _) = c.start();
        c.install(&mut s, "2.0.0").unwrap();
        s.board
            .set_mark(Mark {
                kept: Slot::A,
                once: false,
            })
            .unwrap();
        let mut notes = s.notes();
        notes.trial.as_mut().unwrap().why = Why::Never;
        s.save(&notes).unwrap();
        assert_eq!(c.start().1.failed.map(|f| f.why), Some(Why::Never));
    }

    /// The kernel of the kept system cannot be loaded, long after its trial.
    #[test]
    fn the_other_system_runs_but_is_not_chosen_until_somebody_uses_it() {
        let (c, mut s, _) = Card::on_trial();
        s.keep().unwrap();
        let kernel_b = fs::read(c.card.0.join("b.kernel")).unwrap();
        c.spoil("b.kernel");
        let lost = Some(Failed {
            version: v("2.0.0"),
            why: Why::Later,
        });
        for _ in 0..3 {
            let (mut s, status) = c.start();
            assert_eq!((status.version, status.trial), (Some(v("1.0.0")), None));
            assert_eq!((status.failed, status.unchosen), (lost, true));
            assert_eq!(s.board.mark().unwrap().kept, Slot::B, "the mark stays");
            // Neither of the two is overwritten now.
            assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Trial));
            assert!(s.try_other(v("3.0.0")).is_err());
            // The server alone starts again.
            assert!(c.systems().begin(TIME).unchosen);
        }
        // It was only a bad moment.
        fs::write(c.card.0.join("b.kernel"), &kernel_b).unwrap();
        let status = c.start().1;
        assert_eq!((status.version, status.unchosen), (Some(v("2.0.0")), false));
        assert_eq!(status.failed, None);

        c.spoil("b.kernel");
        let (mut s, _) = c.start();
        cut_power_after(Some(0));
        assert!(s.keep().is_err());
        cut_power_after(None);
        assert_eq!(s.board.mark().unwrap().kept, Slot::B);
        s.keep().unwrap();
        assert!(!stays_file(&c.card.0).exists(), "no guard waits for that");
        for _ in 0..2 {
            let status = c.start().1;
            assert_eq!((status.version, status.unchosen), (Some(v("1.0.0")), false));
            assert_eq!(status.failed, lost, "the owner still hears that");
        }
        // An update puts it right.
        let (mut s, _) = c.start();
        c.install(&mut s, "2.0.1").unwrap();
        c.start().0.keep().unwrap();
        assert_eq!(c.version(), v("2.0.1"));
    }

    /// The mark is damaged and the kernel of A too, so B runs, and nobody knows what was kept.
    #[test]
    fn without_a_mark_and_without_a_kernel_b_is_not_chosen() {
        let (c, mut s, _) = Card::on_trial();
        s.keep().unwrap();
        c.write("mark", b"x");
        c.spoil("a.kernel");
        let (mut s, status) = c.start();
        assert_eq!((status.version, status.unchosen), (Some(v("2.0.0")), true));
        assert!(s.open_other([1, 1]).is_err());
        s.keep().unwrap();
        assert!(!c.start().1.unchosen);
        c.install(&mut c.start().0, "3.0.0").unwrap();
        assert_eq!(c.version(), v("3.0.0"));
    }

    /// The boot loader cannot store that the trial is over before it begins. So it comes at a later start.
    #[test]
    fn a_trial_can_come_later() {
        let c = Card::new();
        let (mut s, _) = c.start();
        c.install(&mut s, "2.0.0").unwrap();
        fs::write(stuck_file(&c.card.0), "").unwrap();
        for _ in 0..2 {
            let (mut s, status) = c.start();
            assert_eq!((status.version, status.trial), (Some(v("1.0.0")), None));
            assert_eq!(status.failed.map(|f| f.why), Some(Why::Waits));
            assert_eq!(status.before, None);
            assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Trial));
            s.keep().unwrap();
        }
        // And in this one the kernel of the kept system does not load either.
        let kernel_a = fs::read(c.card.0.join("a.kernel")).unwrap();
        c.spoil("a.kernel");
        let status = c.start().1;
        assert_eq!((status.version, status.unchosen), (Some(v("2.0.0")), true));
        fs::write(c.card.0.join("a.kernel"), kernel_a).unwrap();
        fs::remove_file(stuck_file(&c.card.0)).unwrap();
        let (mut s, status) = c.start();
        assert_eq!(status.version, Some(v("2.0.0")));
        assert!(status.trial.is_some());
        s.keep().unwrap();
        assert_eq!(c.version(), v("2.0.0"));
    }

    #[test]
    fn the_guard_hears_when_a_system_on_trial_stays() {
        let (c, mut s, _) = Card::on_trial();
        let file = stays_file(&c.card.0);
        assert!(!file.exists());
        s.keep().unwrap();
        assert!(file.exists());
        // The server ended between the two steps.
        fs::remove_file(&file).unwrap();
        assert_eq!(c.systems().begin(TIME).trial, None);
        assert!(file.exists());
        let (c, mut s, _) = Card::on_trial();
        s.give_up(Why::Unused);
        assert!(!stays_file(&c.card.0).exists());
    }

    #[test]
    fn only_the_first_start_of_the_server_begins_the_trial() {
        let (c, _, _) = Card::on_trial();
        let file = c.notes.0.join(NOTES);
        let text = fs::read_to_string(&file).unwrap();
        let began = text.lines().find(|l| l.starts_with("began")).unwrap();
        let ago = uptime().saturating_sub(100);
        fs::write(&file, text.replace(began, &format!("began = {ago}"))).unwrap();
        let left = c.systems().begin(TIME).trial.unwrap();
        assert!(left <= Duration::from_secs(500), "{left:?}");
        let time = Duration::from_secs(50);
        assert_eq!(c.systems().begin(time).trial, Some(Duration::ZERO));
    }

    /// While a system is on trial, the other one is the way back.
    #[test]
    fn the_way_back_is_never_overwritten() {
        let (c, mut s, _) = Card::on_trial();
        assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Trial));
        assert!(s.try_other(v("3.0.0")).is_err());
        assert_eq!(c.version(), v("1.0.0"));
        // Between the installation and the restart too.
        let (mut s, _) = c.start();
        c.install(&mut s, "2.0.0").unwrap();
        assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Trial));
        // Too large: nothing was touched, and the owner can still go back.
        c.start().0.keep().unwrap();
        let (mut s, _) = c.start();
        assert_eq!(
            s.open_other([1, sim::PLACES[1] + 1]).err(),
            Some(Problem::Large)
        );
        assert_eq!(c.start().1.before, Some(v("1.0.0")));
        assert!(s.open_other(sim::PLACES).is_ok());
        assert_eq!(c.start().1.before, None);
    }

    #[test]
    fn a_damaged_mark_leads_to_a_whole_system() {
        let damage = |c: &Card| {
            for bad in [&b"x"[..], b"", &[0; 512], &[0xff; 512]] {
                fs::write(mark_file(&c.card.0), bad).unwrap();
                c.start();
            }
            fs::write(mark_file(&c.card.0), "x").unwrap();
        };
        let c = Card::new();
        damage(&c);
        assert_eq!(c.start().1.version, Some(v("1.0.0")));
        // B was in use. The boot loader starts A, and the owner hears that and can go to B again.
        let (c, mut s, _) = Card::on_trial();
        s.keep().unwrap();
        damage(&c);
        let (mut s, status) = c.start();
        assert_eq!(status.version, Some(v("1.0.0")));
        assert_eq!(status.failed.map(|f| f.why), Some(Why::Later));
        assert_eq!(status.before, Some(v("2.0.0")));
        assert_eq!(s.board.mark().unwrap().kept, Slot::A, "it was put right");
        assert!(s.back().unwrap());
        c.start().0.keep().unwrap();
        let status = c.start().1;
        assert_eq!((status.version, status.failed), (Some(v("2.0.0")), None));
        // During a trial: it is not kept by that, and nothing is written over the other one.
        let (c, mut s, _) = Card::on_trial();
        c.write("mark", b"x");
        assert!(s.open_other([1, 1]).is_err());
        assert!(c.systems().begin(TIME).trial.is_some());
        assert_eq!(c.version(), v("1.0.0"));
    }

    /// B is kept, and the new system is in A, which starts without a mark. It is on trial all the same.
    #[test]
    fn a_new_system_in_a_does_not_stay_because_of_a_damaged_mark() {
        for used in [false, true] {
            let (c, mut s, _) = Card::on_trial();
            s.keep().unwrap();
            c.install(&mut s, "3.0.0").unwrap();
            c.write("mark", b"x");
            let (mut s, status) = c.start();
            assert_eq!(status.version, Some(v("3.0.0")));
            assert!(status.trial.is_some());
            assert_eq!(s.board.mark().unwrap().kept, Slot::B);
            assert!(
                c.systems().begin(TIME).trial.is_some(),
                "the server starts again"
            );
            if used {
                s.keep().unwrap();
            }
            let now = if used { "3.0.0" } else { "2.0.0" };
            assert_eq!(c.version(), v(now));
        }
    }

    /// Somebody asks to go back while an update is already written over that system.
    #[test]
    fn nobody_goes_back_to_what_is_being_written() {
        let (c, mut s, _) = Card::on_trial();
        s.keep().unwrap();
        assert!(s.open_other([1, 1]).is_ok());
        assert!(!c.systems().back().unwrap());
        assert_eq!(c.version(), v("2.0.0"));
    }

    #[test]
    fn a_system_with_another_version_than_the_update_said_is_noticed() {
        let (c, _, _) = Card::on_trial();
        assert!(!c.systems().is_wrong());
        for version in ["2.0.1", "?", ""] {
            c.write("version", version.as_bytes());
            assert!(c.systems().is_wrong());
        }
        assert!(!Card::new().start().0.is_wrong());
    }

    /// Without this, the device would restart for ever.
    #[test]
    fn a_card_that_stores_nothing_is_no_reason_to_restart() {
        let (c, mut s, _) = Card::on_trial();
        assert!(s.give_up(Why::Ended));
        // The mark is gone, and a new one cannot be stored.
        c.write("mark", b"x");
        cut_power_after(Some(0));
        assert!(!s.give_up(Why::Ended));
        cut_power_after(None);
        assert!(s.give_up(Why::Ended));
        assert_eq!(c.version(), v("1.0.0"));
    }

    /// A is new and runs because the mark is damaged, and nothing can be stored. The owner goes back.
    #[test]
    fn going_back_from_a_trial_is_sure_or_an_error() {
        let (c, mut s, _) = Card::on_trial();
        s.keep().unwrap();
        c.install(&mut s, "3.0.0").unwrap();
        c.write("mark", b"x");
        boot(&c.card.0).unwrap();
        let mut s = c.systems();
        cut_power_after(Some(0));
        assert!(s.begin(TIME).trial.is_some());
        assert!(s.back().is_err());
        assert!(s.begin(TIME).trial.is_some(), "it is still a trial");
        cut_power_after(None);
        assert!(s.back().unwrap());
        assert_eq!(c.version(), v("2.0.0"));
        // The notes cannot be stored, but the mark leads back.
        let (c, mut s, _) = Card::on_trial();
        fs::remove_dir_all(&c.notes.0).unwrap();
        assert!(s.back().unwrap());
        fs::create_dir(&c.notes.0).unwrap();
        assert_eq!(c.version(), v("1.0.0"));
    }

    /// Somebody keeps the system while an update begins to overwrite the other one.
    #[test]
    fn two_processes_do_not_undo_what_the_other_one_notes() {
        for _ in 0..20 {
            let (c, _, _) = Card::on_trial();
            std::thread::scope(|t| {
                t.spawn(|| c.systems().keep().unwrap());
                let mut s = c.systems();
                while s.open_other([1, 1]).is_err() {}
            });
            assert_eq!(c.systems().begin(TIME).before, None);
        }
    }

    #[test]
    fn a_process_that_does_not_let_go_stops_nobody() {
        use std::os::unix::fs::PermissionsExt;
        let (c, mut s, _) = Card::on_trial();
        drop(s.lock().unwrap());
        let file = c.notes.0.join("systems.lock");
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let other = c.systems().lock().unwrap();
        s.keep().unwrap();
        assert!(stays_file(&c.card.0).exists());
        assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Storage));
        drop(other);
        let (mut s, status) = c.start();
        assert_eq!((status.version, status.failed), (Some(v("2.0.0")), None));
        assert_eq!(status.before, Some(v("1.0.0")));
        assert!(s.open_other([1, 1]).is_ok());
        let (c, mut s, _) = Card::on_trial();
        let _other = c.systems().lock().unwrap();
        assert!(s.give_up(Why::Unused));
        assert_eq!(c.version(), v("1.0.0"));
    }

    #[test]
    fn the_first_reason_stays() {
        for why in [Why::Wrong, Why::Ended, Why::Storage] {
            let (c, mut s, _) = Card::on_trial();
            assert!(s.give_up(why) && s.give_up(Why::Unused));
            assert_eq!(c.start().1.failed.map(|f| f.why), Some(why));
        }
    }

    /// The card said that it could not store the mark, but it did.
    #[test]
    fn the_guard_hears_it_also_at_the_second_try() {
        let (c, mut s, _) = Card::on_trial();
        let (kept, once) = (Slot::B, false);
        s.board.set_mark(Mark { kept, once }).unwrap();
        assert!(!stays_file(&c.card.0).exists());
        s.keep().unwrap();
        assert!(stays_file(&c.card.0).exists());
    }

    #[test]
    fn what_cannot_be_kept_now_can_be_kept_later() {
        let (c, mut s, _) = Card::on_trial();
        cut_power_after(Some(0));
        assert!(s.keep().is_err());
        cut_power_after(None);
        s.keep().unwrap();
        assert_eq!(c.version(), v("2.0.0"));
        let (c, mut s, _) = Card::on_trial();
        s.give_up(Why::Storage);
        assert_eq!(c.start().1.failed.map(|f| f.why), Some(Why::Storage));
    }

    /// The partition with the notes is gone or can only be read. A new system that has this problem must not stay by itself.
    #[test]
    fn without_notes_the_mark_counts() {
        let (mut c, _, _) = Card::on_trial();
        c.notes = Dir::new();
        assert!(c.systems().begin(TIME).trial.is_some());
        fs::remove_dir_all(&c.notes.0).unwrap();
        let mut s = c.systems();
        let status = s.begin(TIME);
        assert!(status.trial.is_some());
        s.give_up(Why::Unused);
        let (mut s, status) = c.start();
        assert_eq!((status.version, status.trial), (Some(v("1.0.0")), None));
        assert_eq!(s.open_other([1, 1]).err(), Some(Problem::Storage));
        assert!(s.try_other(v("2.0.0")).is_err());
        assert_eq!(c.version(), v("1.0.0"));
        fs::create_dir(&c.notes.0).unwrap();
        for junk in ["", "a = 3", "\0", "a = \"../x\"", "[trial]\nslot = \"c\""] {
            fs::write(c.notes.0.join(NOTES), junk).unwrap();
            assert_eq!(c.version(), v("1.0.0"), "{junk}");
        }
    }

    /// The boot loader could not clear the mark. Then the server does, or the trial would come again and again.
    #[test]
    fn a_trial_happens_once() {
        let (c, _, _) = Card::on_trial();
        let mut s = c.systems();
        let (kept, once) = (Slot::A, true);
        s.board.set_mark(Mark { kept, once }).unwrap();
        assert!(s.begin(TIME).trial.is_some());
        assert_eq!(c.version(), v("1.0.0"));
    }

    #[test]
    fn a_system_without_a_version_gets_no_other() {
        let c = Card::new();
        c.start();
        c.write("version", b"?");
        let mut s = c.systems();
        assert_eq!(s.begin(TIME).version, None);
        assert_eq!(c.install(&mut s, "2.0.0"), Err(Problem::Systems));
    }

    /// Everything that somebody can do, from the update to the way back. An error means that the power is gone.
    fn everything(c: &Card) -> Result<(), ()> {
        let no = |_| ();
        let (mut s, _) = c.start();
        c.install(&mut s, "2.0.0").map_err(|_| ())?;
        let (mut s, _) = c.start();
        s.keep().map_err(no)?;
        s.back().map_err(no)?;
        let (mut s, _) = c.start();
        s.keep().map_err(no)?;
        s.back().map_err(no)?;
        let (mut s, _) = c.start();
        s.keep().map_err(no)?;
        // This one is written over A, which starts when nobody can read the mark.
        c.install(&mut s, "3.0.0").map_err(|_| ())?;
        let (mut s, _) = c.start();
        s.keep().map_err(no)?;
        s.back().map_err(no)?;
        c.start();
        c.start();
        let (mut s, _) = c.start();
        c.install(&mut s, "3.1.0").map_err(|_| ())
    }

    /// The power goes at each step once. Afterwards a whole system runs each time, what it says about the other one is true, and the next
    /// update works.
    #[test]
    fn a_power_cut_at_any_step_does_no_harm() {
        for cut in [Cut::Before, Cut::Torn, Cut::Gone] {
            CUT.set(cut);
            cut_everywhere();
        }
    }

    fn cut_everywhere() {
        let mut cuts = 0;
        loop {
            let c = Card::new();
            cut_power_after(Some(cuts));
            let done = everything(&c);
            let left = power().is_ok();
            cut_power_after(None);
            let (_, status) = c.start();
            if status.trial.is_some() {
                // Nobody used it, so it is gone after the next cut.
                assert_ne!(c.start().1.version, status.version, "cut {cuts}");
            }
            let (mut s, status) = c.start();
            assert_eq!(status.trial, None, "cut {cuts}");
            assert_eq!(c.version(), status.version.unwrap(), "cut {cuts}");
            // As if somebody opened the page.
            s.keep().unwrap();
            if let Some(before) = status.before {
                assert!(s.back().unwrap());
                assert_eq!(c.version(), before, "cut {cuts}");
            }
            let (mut s, _) = c.start();
            c.install(&mut s, "4.0.0").unwrap();
            c.start().0.keep().unwrap();
            assert_eq!(c.version(), v("4.0.0"), "cut {cuts}");
            if left {
                assert!(done.is_ok());
                break;
            }
            cuts += 1;
        }
        assert!(cuts > 30, "{cuts}");
    }
}
