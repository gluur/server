//! Which settings are in use, and the way back to the ones before.

use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gluur_core::board::Network;
use gluur_core::link::{self, Message};
use gluur_core::net::{FromNet, Phase, Refused, Secret, Settings, State, ToNet, Wireless};
use gluur_core::wire::Fields;

/// Until the answer to the browser is out.
const SOON: Duration = Duration::from_secs(1);

enum Stage {
    Stored,
    /// The new ones come into use then.
    Soon(Instant, Settings),
    /// They are in use, and the old ones come back then.
    Trial(Instant),
}

/// The name of the file.
pub const SETTINGS: &str = "settings";

pub struct Keeper {
    system: Box<dyn Network>,
    file: PathBuf,
    /// Survives a restart.
    stored: Settings,
    used: Settings,
    stage: Stage,
    came_back: bool,
    trial: Duration,
}

impl Keeper {
    /// Uses the stored settings. Without any, the wired network gets its address from the router, and the radio stays off.
    pub fn new(system: Box<dyn Network>, folder: &Path, trial: Duration) -> Self {
        let file = folder.join(SETTINGS);
        let stored = load(&file).unwrap_or_else(|e| {
            gluur_core::log!("net: the settings cannot be read, so the normal ones are used: {e}");
            Settings::default()
        });
        let mut k = Keeper {
            system,
            file,
            used: stored.clone(),
            stored,
            stage: Stage::Stored,
            came_back: false,
            trial,
        };
        if let Err(e) = k.system.apply(None, &k.used) {
            gluur_core::log!("net: the settings do not work: {e}");
        }
        k
    }

    /// When [`Keeper::work`] must be called.
    pub fn next(&self) -> Option<Instant> {
        match &self.stage {
            Stage::Stored => None,
            Stage::Soon(t, _) | Stage::Trial(t) => Some(*t),
        }
    }

    pub fn work(&mut self, now: Instant) {
        self.system.work(now);
        if self.next().is_none_or(|t| now < t) {
            return;
        }
        match std::mem::replace(&mut self.stage, Stage::Stored) {
            Stage::Soon(_, new) => {
                gluur_core::log!("net: new settings, on trial");
                let before = std::mem::replace(&mut self.used, new);
                match self.system.apply(Some(&before), &self.used) {
                    // From now on, because it may have taken a while.
                    Ok(()) => self.stage = Stage::Trial(Instant::now().max(now) + self.trial),
                    Err(e) => {
                        gluur_core::log!("net: the new settings do not work: {e}");
                        self.back();
                    }
                }
            }
            Stage::Trial(_) => {
                gluur_core::log!("net: nobody came with the new settings");
                self.back();
            }
            Stage::Stored => {}
        }
    }

    fn back(&mut self) {
        gluur_core::log!("net: back to the settings before");
        let tried = std::mem::replace(&mut self.used, self.stored.clone());
        if let Err(e) = self.system.apply(Some(&tried), &self.used) {
            gluur_core::log!("net: the settings before do not work: {e}");
        }
        self.came_back = true;
    }

    pub fn answer(&mut self, message: ToNet, now: Instant) -> FromNet {
        let done = match message {
            ToNet::Look => Ok(()),
            ToNet::Scan => {
                return self.system.scan().map_or_else(
                    |e| {
                        gluur_core::log!("net: no list of networks: {e}");
                        FromNet::Refused(Refused::Radio)
                    },
                    FromNet::Found,
                );
            }
            ToNet::Try(s) => self.try_out(s, now),
            ToNet::Keep => self.keep(),
        };
        match done {
            Ok(()) => FromNet::State(self.state(now)),
            Err(r) => FromNet::Refused(r),
        }
    }

    fn try_out(&mut self, mut new: Settings, now: Instant) -> Result<(), Refused> {
        if !matches!(self.stage, Stage::Stored) {
            return Err(Refused::Now);
        }
        if !new.is_possible() {
            return Err(Refused::Settings);
        }
        if let Some(w) = &mut new.wireless {
            if w.secret == Secret::Same {
                let known = self.used.wireless.as_ref();
                let known = known.filter(|k| k.network == w.network);
                w.secret = known.ok_or(Refused::Settings)?.secret.clone();
            }
            if !self.system.links().iter().any(|l| l.wireless) {
                return Err(Refused::Radio);
            }
        }
        self.came_back = false;
        self.stage = Stage::Soon(now + SOON, new);
        Ok(())
    }

    fn keep(&mut self) -> Result<(), Refused> {
        match self.stage {
            Stage::Trial(_) => {}
            // It came twice, for example from two pages.
            Stage::Stored if self.used == self.stored && !self.came_back => return Ok(()),
            _ => return Err(Refused::Now),
        }
        store(&self.file, &self.used).map_err(|e| {
            gluur_core::log!("net: the settings could not be stored: {e}");
            Refused::Storage
        })?;
        gluur_core::log!("net: the new settings work and stay");
        self.stored = self.used.clone();
        self.stage = Stage::Stored;
        Ok(())
    }

    fn state(&mut self, now: Instant) -> State {
        let (phase, settings) = match &self.stage {
            Stage::Stored => (Phase::Stored, &self.used),
            Stage::Soon(_, new) => (Phase::Soon, new),
            Stage::Trial(end) => {
                let left = end.saturating_duration_since(now).as_secs();
                (Phase::Trial(left.min(65_535) as u16), &self.used)
            }
        };
        let mut settings = settings.clone();
        // No password ever leaves this process.
        if let Some(Wireless {
            secret: s @ Secret::New(_),
            ..
        }) = &mut settings.wireless
        {
            *s = Secret::Same;
        }
        State {
            phase,
            came_back: self.came_back,
            links: self.system.links(),
            settings,
        }
    }
}

/// The file is a message like the one from the web role, so that the same checks count for both.
fn load(file: &Path) -> io::Result<Settings> {
    let data = match std::fs::read(file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Settings::default()),
        r => r?,
    };
    decode(&data)
}

/// Reads what [`encode`] made.
pub fn decode(data: &[u8]) -> io::Result<Settings> {
    let mut f = Fields(data.get(4..).unwrap_or_default());
    let message = ToNet::read(&mut f).and_then(|m| f.end().map(|()| m));
    match message.map_err(io::Error::other)? {
        ToNet::Try(s) if s.is_possible() => Ok(s),
        _ => Err(io::Error::other("something else is in the file")),
    }
}

/// The settings as they are in the file.
pub fn encode(settings: &Settings) -> Vec<u8> {
    let mut data = Vec::new();
    link::encode(&ToNet::Try(settings.clone()), &mut data);
    data
}

/// Only root can read it, because the password of the wireless network is in it. After a power cut either the old or the new one is there.
fn store(file: &Path, settings: &Settings) -> io::Result<()> {
    let data = encode(settings);
    let new = file.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut f = File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    f.write_all(&data)?;
    f.sync_all()?;
    std::fs::rename(&new, file)?;
    File::open(file.parent().unwrap_or(Path::new("/")))?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gluur_core::net::{Address, Link, Station};
    use std::sync::{Arc, Mutex};

    type Record = Arc<Mutex<Vec<Settings>>>;

    struct Fake {
        used: Record,
        radio: bool,
        broken: bool,
    }

    impl Network for Fake {
        fn links(&mut self) -> Vec<Link> {
            let link = |wireless| Link {
                wireless,
                connected: true,
                hardware: [2; 6],
                addresses: Vec::new(),
                network: None,
            };
            let all = [false, true].map(link).into_iter();
            all.filter(|l| self.radio || !l.wireless).collect()
        }

        fn scan(&mut self) -> io::Result<Vec<Station>> {
            Err(io::Error::other("no radio"))
        }

        fn apply(&mut self, _: Option<&Settings>, now: &Settings) -> io::Result<()> {
            self.used.lock().unwrap().push(now.clone());
            if self.broken && now.wireless.is_some() {
                return Err(io::Error::other("broken"));
            }
            Ok(())
        }
    }

    struct Test {
        folder: PathBuf,
        used: Record,
        now: Instant,
    }

    impl Drop for Test {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    impl Test {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("gluur-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir(&folder).unwrap();
            let (used, now) = (Record::default(), Instant::now());
            Test { folder, used, now }
        }

        fn keeper(&self, radio: bool, broken: bool) -> Keeper {
            let used = self.used.clone();
            let fake = Fake {
                used,
                radio,
                broken,
            };
            Keeper::new(Box::new(fake), &self.folder, TRIAL)
        }

        fn last(&self) -> Settings {
            self.used.lock().unwrap().last().unwrap().clone()
        }

        fn after(&mut self, k: &mut Keeper, time: Duration) {
            self.now += time;
            k.work(self.now);
        }
    }

    const TRIAL: Duration = Duration::from_secs(100);

    fn home(secret: Secret) -> Settings {
        Settings {
            wired: Address::Auto,
            wireless: Some(Wireless {
                network: "Home".into(),
                secret,
                hidden: false,
                address: Address::Auto,
            }),
        }
    }

    fn new_secret() -> Settings {
        home(Secret::New("correct horse".into()))
    }

    fn phase(a: FromNet) -> (Phase, bool) {
        match a {
            FromNet::State(s) => (s.phase, s.came_back),
            a => panic!("{a:?}"),
        }
    }

    #[test]
    fn settings_that_somebody_uses_stay() {
        let mut t = Test::new("stay");
        let mut k = t.keeper(true, false);
        assert_eq!(t.last(), Settings::default());
        let a = k.answer(ToNet::Try(new_secret()), t.now);
        assert_eq!(phase(a), (Phase::Soon, false));
        // Not before they are in use: the page can still reach the old address.
        assert_eq!(k.answer(ToNet::Keep, t.now), FromNet::Refused(Refused::Now));
        t.after(&mut k, SOON);
        assert_eq!(t.last(), new_secret());
        assert!(!k.file.exists());
        assert!(matches!(
            phase(k.answer(ToNet::Look, t.now)).0,
            Phase::Trial(98..)
        ));
        assert_eq!(
            k.answer(ToNet::Try(new_secret()), t.now),
            FromNet::Refused(Refused::Now)
        );
        for _ in 0..2 {
            assert_eq!(phase(k.answer(ToNet::Keep, t.now)), (Phase::Stored, false));
        }
        t.after(&mut k, 2 * TRIAL);
        assert_eq!(t.last(), new_secret());
        // Also after a restart, and nobody but root can read the file.
        let mut k = t.keeper(true, false);
        assert_eq!(t.last(), new_secret());
        let mode = std::fs::metadata(&k.file).unwrap();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode.permissions()) & 0o777,
            0o600
        );
        // The password does not come out again, but it can be used again.
        let FromNet::State(s) = k.answer(ToNet::Look, t.now) else {
            panic!()
        };
        assert_eq!(s.settings, home(Secret::Same));
        k.answer(ToNet::Try(home(Secret::Same)), t.now);
        t.after(&mut k, SOON);
        assert_eq!(t.last(), new_secret());
    }

    #[test]
    fn settings_that_nobody_uses_go_away() {
        let mut t = Test::new("back");
        let mut k = t.keeper(true, false);
        k.answer(ToNet::Try(new_secret()), t.now);
        t.after(&mut k, SOON);
        t.after(&mut k, TRIAL / 2);
        assert_eq!(t.last(), new_secret());
        t.after(&mut k, TRIAL);
        assert_eq!(t.last(), Settings::default());
        assert_eq!(phase(k.answer(ToNet::Look, t.now)), (Phase::Stored, true));
        // Too late.
        assert_eq!(k.answer(ToNet::Keep, t.now), FromNet::Refused(Refused::Now));
        // A power cut on trial.
        k.answer(ToNet::Try(new_secret()), t.now);
        t.after(&mut k, SOON);
        assert_eq!(t.last(), new_secret());
        drop(t.keeper(true, false));
        assert_eq!(t.last(), Settings::default());
    }

    #[test]
    fn what_cannot_work_is_not_tried() {
        let mut t = Test::new("refuse");
        let mut k = t.keeper(false, false);
        let r = |r| FromNet::Refused(r);
        assert_eq!(k.answer(ToNet::Try(new_secret()), t.now), r(Refused::Radio));
        assert_eq!(k.answer(ToNet::Scan, t.now), r(Refused::Radio));
        let mut k = t.keeper(true, true);
        for s in [home(Secret::Same), home(Secret::New("short".into()))] {
            assert_eq!(k.answer(ToNet::Try(s), t.now), r(Refused::Settings));
        }
        // The system refuses it, so the old ones come back at once.
        k.answer(ToNet::Try(new_secret()), t.now);
        t.after(&mut k, SOON);
        assert_eq!(t.last(), Settings::default());
        assert_eq!(phase(k.answer(ToNet::Look, t.now)), (Phase::Stored, true));
    }

    #[test]
    fn a_damaged_file_does_not_stop_the_device() {
        let t = Test::new("damaged");
        for bad in [&b""[..], b"x", &[9; 100]] {
            std::fs::write(t.folder.join(SETTINGS), bad).unwrap();
            t.keeper(true, false);
            assert_eq!(t.last(), Settings::default());
        }
    }
}
