//! Starts the roles, connects them and starts them again when one ends.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::board::PowerButtons;
use gluur_core::handoff::{self, FromVideoRole, FromWeb, ToRole};
use gluur_core::sizes::Next;
use gluur_core::system::Change;
use gluur_update::link::{self, Info, Report, Wish};
use gluur_update::package::Problem;
use gluur_update::releases::Wanted;
use gluur_update::systems::Systems;
use gluur_update::versions;
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::SendFlags;

use crate::Options;
use crate::fetch::{Found, Task, Tries};
use crate::sandbox::{self, Role};
use crate::screen::Finder;
use crate::system::System;
use crate::usb_speed::{self, UsbSpeed};

const NAMES: [&str; 6] = ["web", "video", "input", "drive", "net", "screen"];
const WEB: usize = 0;
const VIDEO: usize = 1;
const INPUT: usize = 2;
const SCREEN: usize = 5;
/// Wait this long before a role is started again.
const PAUSE: Duration = Duration::from_secs(1);
/// The video role is tried again after twice the pause each time, up to this. Each try uses the hardware, and often only a restart of the
/// device helps.
const LONGEST: Duration = Duration::from_secs(60);
/// It worked if it ran for so long.
const WORKED: Duration = Duration::from_secs(20);

/// Starts a role. It ends when the returned socket closes.
pub fn spawn(name: &str, options: &Options, size: Option<Next>) -> io::Result<(Child, OwnedFd)> {
    let (ours, theirs) = handoff::pair()?;
    let child = Command::new(std::env::current_exe()?)
        .args(["role", name])
        .args(&options.given)
        .args(size.iter().flat_map(|s| ["--size".into(), s.to_string()]))
        .env_clear()
        .stdin(Stdio::from(theirs))
        .spawn()?;
    Ok((child, ours))
}

struct Running {
    name: &'static str,
    running: Option<(Child, OwnedFd)>,
    /// When to start it.
    start: Instant,
    /// How long to wait after its end.
    pause: Duration,
    /// How the video role wants to start.
    size: Option<Next>,
    /// It asked for its end, to start again with that.
    again: bool,
}

impl Running {
    fn spawn(&mut self, options: &Options) -> io::Result<()> {
        self.running = Some(spawn(self.name, options, self.size)?);
        Ok(())
    }

    fn give(&self, message: ToRole) {
        if let Some((_, control)) = &self.running {
            // If this fails, the role has just ended, and it gets a new link after its restart.
            let _ = handoff::send_to_role(control, message);
        }
    }

    fn wait(&mut self, worked: bool) {
        if worked || self.name != "video" {
            self.pause = PAUSE;
        }
        self.start = Instant::now() + self.pause;
        self.pause = (2 * self.pause).min(LONGEST);
    }

    /// Ends the role in order, and then it starts again at once. `false`: it does not run, or it ends already.
    fn renew(&mut self) -> bool {
        if let Some((_, control)) = &self.running
            && !self.again
            // It reads the end of the link, and we still see what it says until it is gone.
            && rustix::net::shutdown(control, rustix::net::Shutdown::Write).is_ok()
        {
            self.again = true;
            return true;
        }
        false
    }

    /// Ends the video role in order and starts it again with this size.
    fn restart(&mut self, next: Next) {
        if self.renew() {
            gluur_core::log!("start: the video role starts again for {}", next.size);
            self.size = Some(next);
        }
    }

    /// Notices the end of the process.
    fn check(&mut self) -> io::Result<()> {
        if let Some((child, _)) = &mut self.running
            && let Some(status) = child.try_wait()?
        {
            self.running = None;
            if std::mem::take(&mut self.again) && status.success() {
                self.start = Instant::now();
                return Ok(());
            }
            gluur_core::log!("start: the {} role ended ({status})", self.name);
            // Perhaps that size was the reason.
            self.size = None;
            let ran = self.start.elapsed();
            self.wait(ran > WORKED);
        }
        Ok(())
    }
}

fn folder(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Makes the folders of the roles. As root, the web role's folder and what is in it become its own.
pub fn folders(options: &Options) -> io::Result<()> {
    let state = &options.state;
    let web = state.join("web");
    let sim = options.is_simulated();
    folder(&web)?;
    folder(&state.join(sandbox::NOTHING))?;
    for f in ["proc", sandbox::DRIVES[0], sandbox::DRIVES[1]] {
        folder(&state.join(sandbox::DRIVE).join(f))?;
    }
    let net = state.join("net");
    if options.network {
        folder(&net)?;
    }
    if sim {
        folder(&state.join("sim"))?;
    }
    if !rustix::process::geteuid().is_root() {
        gluur_core::log!("start: not root, so all roles are the same user and see all files");
        return Ok(());
    }
    // It becomes the root folder of that role, but belongs to root.
    std::fs::set_permissions(
        state.join(sandbox::DRIVE),
        std::fs::Permissions::from_mode(0o755),
    )?;
    if options.video && !sim {
        let video = state.join("video");
        match options.hardware().firmware() {
            Some(f) => encoder_firmware(&video, f)?,
            None => folder(&video)?,
        }
    }
    let id = Role::Web.id();
    if std::fs::metadata(&web)?.uid() != id {
        // Only while the folder is not its own yet: what is in there is not from the web role, so it cannot trick us.
        for entry in std::fs::read_dir(&web)? {
            std::os::unix::fs::lchown(entry?.path(), Some(id), Some(id))?;
        }
        std::fs::set_permissions(&web, std::fs::Permissions::from_mode(0o700))?;
        std::os::unix::fs::lchown(&web, Some(id), Some(id))?;
    }
    images(&web.join("images"))?;
    if options.network {
        let id = Some(Role::Net.id());
        std::os::unix::fs::lchown(&net, id, id)?;
    }
    if sim {
        // The simulated input finds the simulated screen by name.
        for f in [state, &state.join("sim")] {
            std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o711))?;
        }
    }
    Ok(())
}

/// The folder for the images. The web role owns it, and what is made in it belongs to the group of the drive role, because the kernel
/// opens an image with the rights of that one.
fn images(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::lchown;
    if !path.exists() {
        folder(path)?;
    }
    let (user, group) = (Role::Web.id(), Role::Drive.id());
    let is = std::fs::symlink_metadata(path)?;
    if !is.is_dir() {
        return Err(io::Error::other(format!("{} is no folder", path.display())));
    }
    if (is.uid(), is.gid()) == (user, group) {
        return Ok(());
    }
    if ![0, user].contains(&is.uid()) || std::fs::read_dir(path)?.next().is_some() {
        let text = format!("{} is used for something else", path.display());
        return Err(io::Error::other(text));
    }
    lchown(path, Some(user), Some(group))?;
    // The group goes on to new files.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o2750))
}

/// Lets go of the buttons when the input role cannot: the kernel leaves a line as it is when a process ends.
struct Watch {
    buttons: Option<Box<dyn PowerButtons>>,
    /// The line to a board in the supply. Only the input role reads it.
    supply: Option<OwnedFd>,
    down: Option<Instant>,
}

/// Longer than the longest press.
const TOO_LONG: Duration = Duration::from_millis(7500);

impl Watch {
    fn new(options: &Options) -> Self {
        let board = options.hardware();
        if !board.has_power() {
            return Watch {
                buttons: None,
                supply: None,
                down: None,
            };
        }
        let supply = board
            .has_supply(options)
            .then(|| board.supply_line(options));
        let supply = supply.and_then(|line| {
            line.inspect_err(|e| gluur_core::log!("start: no DC board can be used: {e}"))
                .ok()
        });
        let buttons = match board.buttons(options) {
            Ok(b) => Some(b),
            Err(e) => {
                // Otherwise the input role opens them too, and says why there are none.
                if board.shares_buttons() {
                    gluur_core::log!("start: no power buttons: {e}");
                }
                None
            }
        };
        Watch {
            buttons,
            supply,
            down: None,
        }
    }

    fn release(&mut self) {
        self.down = None;
        if let Some(Err(e)) = self.buttons.as_mut().map(|b| b.release()) {
            gluur_core::log!("start: cannot let go of the power buttons: {e}");
        }
    }

    /// For the input role, if it cannot open them itself.
    fn share(&self) -> Option<OwnedFd> {
        let shared = match (&self.buttons, &self.supply) {
            (Some(b), _) => b.share(),
            (None, Some(line)) => line.try_clone().map(Some),
            (None, None) => return None,
        };
        shared.unwrap_or_else(|e| {
            gluur_core::log!("start: no power buttons: {e}");
            None
        })
    }

    /// Whether the input role holds a button for too long and must be stopped.
    fn too_long(&mut self) -> bool {
        let down = self
            .buttons
            .as_ref()
            .is_some_and(|b| b.is_down().unwrap_or(false));
        let now = Instant::now();
        self.down = down.then(|| self.down.unwrap_or(now));
        self.down.is_some_and(|t| now >= t + TOO_LONG)
    }
}

/// Makes the folder in which the net role finds its settings, and our own program for `udhcpc`. The role cannot reach the real places,
/// because only root may look into the folders above them.
fn network(options: &Options) -> io::Result<()> {
    use rustix::mount::mount_bind;
    if !sandbox::is_root() {
        return Err(io::Error::other("only root can change it"));
    }
    sandbox::own_mounts()?;
    let place = Path::new(sandbox::NET);
    let is = |path: &Path| std::fs::symlink_metadata(path);
    if is(place).is_err() {
        std::fs::create_dir(place)?;
    }
    if !is(place)?.is_dir() {
        return Err(io::Error::other(format!(
            "{} is no folder",
            place.display()
        )));
    }
    std::fs::set_permissions(place, std::fs::Permissions::from_mode(0o755))?;
    // While it belongs to root, nobody can put a link there. An earlier role may have left some.
    std::os::unix::fs::lchown(place, Some(0), Some(0))?;
    let (settings, event) = (
        place.join(sandbox::NET_SETTINGS),
        place.join(gluur_net::EVENT),
    );
    for f in [&settings, &event] {
        match is(f) {
            Err(_) => {}
            Ok(m) if m.is_dir() => std::fs::remove_dir(f)?,
            Ok(_) => std::fs::remove_file(f)?,
        }
    }
    std::fs::create_dir(&settings)?;
    std::fs::File::create_new(&event)?;
    mount_bind(options.state.join("net"), &settings)?;
    mount_bind(std::env::current_exe()?, &event)?;
    let id = Some(Role::Net.id());
    std::os::unix::fs::lchown(place, id, id)
}

#[derive(PartialEq)]
enum Images {
    Usable,
    /// The folder of the option cannot be used. The one in the state folder does not replace it: there may be too little room.
    Missing,
}

/// Makes what the roles find when they start. Without the USB device or the mounts the rest still works.
fn prepare(options: &Options) -> io::Result<Images> {
    if !sandbox::is_root() {
        return Ok(Images::Usable);
    }
    let sim = options.is_simulated();
    let bind = options.images.as_deref();
    if sim && bind.is_none() {
        return Ok(Images::Usable);
    }
    if let Err(e) = sandbox::own_mounts() {
        gluur_core::log!("start: no virtual drive: no own view of the file system: {e}");
        return Ok(bind.map_or(Images::Usable, |_| Images::Missing));
    }
    let mount = |from: &Path| -> io::Result<()> {
        images(from)?;
        Ok(rustix::mount::mount_bind(
            from,
            options.state.join("web/images"),
        )?)
    };
    let result = match bind.map(mount) {
        Some(Err(e)) => {
            gluur_core::log!("start: no images, because their folder cannot be used: {e}");
            Images::Missing
        }
        _ => Images::Usable,
    };
    if sim {
        return Ok(result);
    }
    let help = options.hardware().usb_help();
    let device = match options.usb {
        None => None,
        Some(_) if !help.is_empty() && !gluur_usb::has_port() => {
            gluur_core::log!("start: the computer gets no keyboard, mouse and drive: {help}");
            None
        }
        Some(id) => {
            let serial = serial(&options.state.join("usb-serial"))?;
            let drive_user = Role::Drive.id();
            let d = gluur_usb::Device {
                id,
                serial,
                drive_user,
                speed: usb_speed::stored(&options.state),
            };
            let made = gluur_usb::define(&d);
            made.map_err(|e| gluur_core::log!("start: no USB device: {e}"))
                .ok()
        }
    };
    let settings = device.map(|()| gluur_usb::drive_folders());
    if let Err(e) = sandbox::drive_folder(options, settings.as_ref()) {
        gluur_core::log!("start: no virtual drive: {e}");
    }
    Ok(result)
}

/// The serial number of the USB device: random, and always the same afterwards. Bulk-only transport, 4.1.1, asks for at least 12 digits.
fn serial(path: &Path) -> io::Result<String> {
    if let Ok(s) = std::fs::read_to_string(path)
        && s.len() == 12
        && s.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Ok(s);
    }
    let mut b = [0; 6];
    rustix::rand::getrandom(&mut b, rustix::rand::GetRandomFlags::empty())?;
    let s: String = b.iter().map(|b| format!("{b:02X}")).collect();
    std::fs::write(path, &s)?;
    Ok(s)
}

/// Makes the folder of the video role, with a copy of the encoder's firmware. The role can read it, and only root can change it.
fn encoder_firmware(root: &Path, firmware: &str) -> io::Result<()> {
    use std::fs::{Permissions, set_permissions};
    let file = root.join(firmware.trim_start_matches('/'));
    let folder = file.parent().unwrap_or(root);
    std::fs::create_dir_all(folder)?;
    for f in folder.ancestors().take_while(|f| f.starts_with(root)) {
        set_permissions(f, Permissions::from_mode(0o755))?;
    }
    match std::fs::read(firmware) {
        Ok(new) => {
            if std::fs::read(&file).ok().as_ref() != Some(&new) {
                std::fs::write(&file, new)?;
            }
            set_permissions(&file, Permissions::from_mode(0o644))
        }
        Err(e) => {
            gluur_core::log!("start: the encoder will not work: {firmware}: {e}");
            Ok(())
        }
    }
}

fn connect(web: &Running, other: &Running) -> io::Result<()> {
    let ((a, b), message): (_, fn(OwnedFd) -> ToRole) = match other.name {
        "video" => (handoff::stream_pair()?, ToRole::Video),
        "input" => (handoff::stream_pair()?, ToRole::Input),
        "net" => (handoff::stream_pair()?, ToRole::Net),
        "screen" => (handoff::stream_pair()?, ToRole::Screen),
        _ => (handoff::pair()?, ToRole::Drive),
    };
    web.give(message(a));
    other.give(message(b));
    Ok(())
}

/// The video hardware does not answer, or another process has it.
#[derive(Default)]
struct Stuck {
    is: bool,
    told: bool,
}

impl Stuck {
    /// Before a new video role: whether another process uses the hardware. That can be a role of an earlier server that hangs in a driver.
    fn in_use(&mut self, options: &Options) -> bool {
        let user = options.hardware().video_user();
        if let Some(user) = &user
            && !self.is
        {
            gluur_core::log!(
                "start: no video, because the hardware is in use by {user}. If that does not end, the device must restart. The next tries come seldom"
            );
        }
        self.set(user.is_some());
        user.is_some()
    }

    fn set(&mut self, is: bool) {
        if self.is && !is {
            gluur_core::log!("start: the video hardware is there again");
        }
        self.is = is;
    }

    fn tell(&mut self, web: &Running, new: bool) {
        if new {
            self.told = false;
        }
        if self.told != self.is && web.running.is_some() {
            web.give(ToRole::VideoStuck(self.is));
            self.told = self.is;
        }
    }
}

/// Whether a restart would bring the version or the system before. The launcher stores that they stay, but it does not say when that is done, and
/// it can be older than this. So we look at what is stored, and tell the web role, which cannot do that.
struct Trial {
    is: bool,
    told: bool,
    next: Instant,
}

/// How often to look.
const LOOK: Duration = Duration::from_secs(1);

impl Trial {
    fn new(info: &Info) -> Self {
        Trial {
            is: info.trial || info.system_trial,
            told: false,
            next: Instant::now(),
        }
    }

    fn work(&mut self, options: &Options, systems: Option<&Systems>) {
        if !self.is || Instant::now() < self.next {
            return;
        }
        self.next = Instant::now() + LOOK;
        let info = &options.info;
        let folder = systems.map(Systems::versions);
        let folder = folder.as_deref().or(options.versions.as_deref());
        let version = !info.trial || folder.is_some_and(|f| versions::is_kept(f, info.version));
        let system = !info.system_trial || systems.is_some_and(Systems::is_kept);
        self.is = !(version && system);
    }

    /// Until it has arrived the web role says that the trial goes on, and that is safe.
    fn tell(&mut self, web: &Running, new: bool) {
        self.told &= !new;
        if !self.is
            && !self.told
            && let Some((_, control)) = &web.running
        {
            self.told = handoff::send_to_role(control, ToRole::Kept).is_ok();
        }
    }
}

/// The process that installs an update, and what follows from that.
struct Updating<'a> {
    launcher: Option<&'a OwnedFd>,
    systems: Option<Systems>,
    role: Option<(Child, OwnedFd)>,
    /// The role got the places for a new system.
    opened: bool,
    /// What it installed.
    done: Option<Wish>,
    /// The launcher was asked for another version or system, and when. From then on nothing may change here. It normally ends us.
    over: Option<Instant>,
    /// When the role started.
    since: Instant,
    /// What to tell the launcher, and when: the browser should hear first how it went.
    wish: Option<(Wish, Instant)>,
}

const ANSWER: Duration = Duration::from_secs(1);
/// If we still run after this, the launcher could not do what we asked for. The other system is marked only after we have ended, so it is safe
/// to go on.
const REFUSED: Duration = Duration::from_secs(60);
/// For a whole update. The web role gives up earlier.
const UPDATE: Duration = Duration::from_secs(2 * 3600);

impl Updating<'_> {
    /// With `only` nothing but this version is installed.
    fn start(&mut self, web: &Running, options: &Options, only: Option<Wanted>) -> io::Result<()> {
        if self.launcher.is_none() || !options.info.possible {
            return Ok(());
        }
        // The web role asks for one after the other. The role before this one may have given its answer a moment ago, and is about to end.
        let end = Instant::now() + Duration::from_millis(300);
        self.work(options)?;
        while self.role.is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
            self.work(options)?;
        }
        if self.is_busy() {
            gluur_core::log!("start: another update is still going on");
            return Ok(());
        }
        if let (Some(slot), Some(versions)) = (options.info.slot, &options.versions) {
            folder(&versions.join(slot.name()))?;
        }
        let role = spawn("update", options, None)?;
        let (a, b) = handoff::stream_pair()?;
        if let Some(o) = only {
            handoff::send_to_role(&role.1, ToRole::Task(o.to_string()))?;
        }
        handoff::send_to_role(&role.1, ToRole::Update(a))?;
        web.give(ToRole::Update(b));
        self.role = Some(role);
        (self.opened, self.done, self.since) = (false, None, Instant::now());
        Ok(())
    }

    /// What the role has said so far. It says two things at most, and one that says more must not keep us busy.
    fn listen(&mut self, options: &Options) {
        for _ in 0..4 {
            let Some((_, control)) = &self.role else {
                return;
            };
            // Nothing yet, or it is gone.
            let Ok(Some(text)) = link::receive_now(control) else {
                return;
            };
            match Report::read(&text) {
                Some(Report::Open(sizes)) if !self.opened && self.done.is_none() => {
                    let result = match &mut self.systems {
                        Some(s) => s.open_other(sizes),
                        None => Err(Problem::Systems),
                    };
                    // If this fails, the role has just ended.
                    let _ = match result {
                        Ok([kernel, system]) => {
                            self.opened = true;
                            handoff::send_to_role(control, ToRole::Part(kernel.into())).and_then(
                                |()| handoff::send_to_role(control, ToRole::Part(system.into())),
                            )
                        }
                        Err(p) => handoff::send_to_role(control, ToRole::Answer(p as u8)),
                    };
                }
                Some(Report::Retire(key)) if self.done.is_none() => {
                    let answer = retire(&key, options).map_or_else(|p| p as u8, |()| 0);
                    let _ = handoff::send_to_role(control, ToRole::Answer(answer));
                }
                Some(Report::Server(v)) if self.done.is_none() && !self.opened => {
                    self.done = Some(Wish::Try(v));
                }
                Some(Report::System(v)) if self.done.is_none() && self.opened => {
                    self.done = Some(Wish::TrySystem(v));
                }
                _ => gluur_core::log!("start: refused a message from the update role"),
            }
        }
    }

    fn is_busy(&self) -> bool {
        self.role.is_some() || self.wish.is_some() || self.over.is_some()
    }

    fn soon(&mut self, wish: Wish) {
        self.wish = Some((wish, Instant::now() + ANSWER));
    }

    /// Going back is not possible while an update is written: perhaps over the system to which that would lead.
    fn back(&mut self, wish: Wish) {
        if self.is_busy() {
            gluur_core::log!("start: nobody can go back while an update is installed");
        } else {
            self.soon(wish);
        }
    }

    fn work(&mut self, options: &Options) -> io::Result<()> {
        if self.over.is_some_and(|t| t.elapsed() > REFUSED) {
            gluur_core::log!("start: the version was not changed");
            self.over = None;
        }
        let ended = match &mut self.role {
            Some((child, _)) if self.since.elapsed() > UPDATE => {
                gluur_core::log!("start: the update takes too long");
                self.done = None;
                let _ = child.kill();
                child.wait()?;
                true
            }
            Some((child, _)) => child.try_wait()?.is_some(),
            None => false,
        };
        // Only this role says that something is installed, and never the web role.
        self.listen(options);
        if ended {
            self.role = None;
            if let Some(wish) = self.done.take() {
                self.soon(wish);
            }
        }
        if let Some((wish, at)) = self.wish
            && Instant::now() >= at
        {
            self.wish = None;
            self.over = Some(Instant::now());
            self.tell(wish);
        }
        Ok(())
    }

    fn tell(&self, wish: Wish) {
        if let Some(l) = self.launcher {
            // If this fails it is gone, and then we end.
            let _ = link::send(l, &wish.text());
        }
    }
}

/// The process that looks for updates. It exists only when the web role asks for it, and that role asks only when the owner wants this.
#[derive(Default)]
struct Looking {
    role: Option<(Child, OwnedFd)>,
    last: Option<Instant>,
}

/// A web role that was taken over must not make us knock at the site again and again.
const SELDOM: Duration = Duration::from_secs(240);

impl Looking {
    fn start(&mut self, web: &Running, options: &Options) -> io::Result<()> {
        let seldom = options.look.as_ref().map_or(SELDOM, |_| Duration::ZERO);
        if self.last.is_some_and(|t| t.elapsed() < seldom) {
            return Ok(());
        }
        // Nobody waits for the last one any more.
        if let Some((mut child, _)) = self.role.take() {
            let _ = child.kill();
            child.wait()?;
        }
        self.last = Some(Instant::now());
        let role = spawn("look", options, None)?;
        let (a, b) = handoff::stream_pair()?;
        handoff::send_to_role(&role.1, ToRole::Look(a))?;
        web.give(ToRole::Look(b));
        self.role = Some(role);
        Ok(())
    }

    /// It ends by itself after a while.
    fn work(&mut self) -> io::Result<()> {
        if let Some((child, _)) = &mut self.role
            && child.try_wait()?.is_some()
        {
            self.role = None;
        }
        Ok(())
    }
}

/// The process that gets a certificate from the ACME server of the owner. It exists only while the web role wants something from there.
#[derive(Default)]
struct Certifying {
    role: Option<(Child, OwnedFd)>,
    tries: Tries,
}

impl Certifying {
    fn start(&mut self, web: &Running, options: &Options) -> io::Result<()> {
        // Nobody waits for the last one any more.
        self.stop();
        let (a, b) = handoff::stream_pair()?;
        web.give(ToRole::Acme(b));
        // A web role that was taken over must not knock at a server again and again.
        if options.look.is_none() && !self.tries.one_more(Instant::now()) {
            gluur_core::log!("start: too many tries to get a certificate");
            let text = "the device does not ask more than 8 times in 15 minutes";
            let mut no = gluur_acme::Problem::new(gluur_acme::Why::Limit, text);
            no.wait = 900;
            return gluur_acme::say(&mut std::fs::File::from(a), &no.word());
        }
        let role = spawn("acme", options, None)?;
        handoff::send_to_role(&role.1, ToRole::Acme(a))?;
        self.role = Some(role);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some((mut child, _)) = self.role.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// It ends by itself after a while.
    fn work(&mut self) {
        if let Some((child, _)) = &mut self.role
            && !matches!(child.try_wait(), Ok(None))
        {
            self.role = None;
        }
    }
}

/// The processes that get an update that a person chose, one after the other. See [`crate::fetch`].
#[derive(Default)]
struct Fetching {
    role: Option<(Child, OwnedFd)>,
    task: Option<Task>,
    /// The same end of the link that the role has, for the next one.
    web: Option<OwnedFd>,
    tries: Tries,
}

impl Fetching {
    fn start(&mut self, web: &Running, options: &Options, wanted: &str) -> io::Result<()> {
        if !options.info.possible {
            return Ok(());
        }
        let wanted: Wanted = wanted
            .parse()
            .map_err(|()| io::Error::other("a strange version"))?;
        let (ours, theirs) = handoff::stream_pair()?;
        web.give(ToRole::Fetch(theirs));
        let no = |why: &str| rustix::net::send(&ours, why.as_bytes(), SendFlags::NOSIGNAL);
        // The one before may have lost its link a moment ago, and is about to end.
        let end = Instant::now() + Duration::from_millis(300);
        self.work(options);
        while self.role.is_some() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
            self.work(options);
        }
        if self.role.is_some() {
            no("no busy\n")?;
            return Ok(());
        }
        // Without a limit in tests, which use other sites.
        if options.look.is_none() && !self.tries.one_more(Instant::now()) {
            gluur_core::log!("start: too many tries to get an update");
            no("no wait\n")?;
            return Ok(());
        }
        self.web = Some(ours);
        self.go(Task::List(wanted), options)
    }

    fn go(&mut self, task: Task, options: &Options) -> io::Result<()> {
        self.end();
        let Some(web) = self.web.take() else {
            return Ok(());
        };
        // Only while there is a next step: at the end nobody else may hold the link open.
        if !matches!(task, Task::Get(..)) {
            self.web = Some(web.try_clone()?);
        }
        let role = spawn("look", options, None)?;
        handoff::send_to_role(&role.1, ToRole::Task(task.to_string()))?;
        handoff::send_to_role(&role.1, ToRole::Look(web))?;
        (self.role, self.task) = (Some(role), Some(task));
        Ok(())
    }

    /// Ends the process of the last step. It has nothing more to do.
    fn end(&mut self) {
        if let Some((mut child, _)) = self.role.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn work(&mut self, options: &Options) {
        let Some((child, control)) = &mut self.role else {
            return;
        };
        let ended = !matches!(child.try_wait(), Ok(None));
        let said = link::receive_now(&*control).ok().flatten();
        let next = said.and_then(|t| self.task.as_ref()?.next(Found::read(&t)?));
        if let Some(next) = next {
            if let Err(e) = self.go(next, options) {
                gluur_core::log!("start: cannot get the update: {e}");
                self.stop();
            }
        } else if ended {
            self.stop();
        }
    }

    /// The web role sees the end of the link.
    fn stop(&mut self) {
        self.end();
        (self.web, self.task) = (None, None);
    }
}

/// The key that signed the update does not say this about itself, so one is always left. A role that was taken over must not end all updates.
fn retire(key: &str, options: &Options) -> Result<(), Problem> {
    use gluur_update::package::{fingerprint, retire, retired};
    let folder = options.versions.as_deref().ok_or(Problem::Storage)?;
    let gone = retired(folder)?;
    let mut left = options.update_keys.iter().map(fingerprint);
    if !left.any(|k| k != key && !gone.contains(&k)) {
        return Err(Problem::Form);
    }
    retire(folder, &[key.to_owned()])
}

/// How long the display may take to go dark at the end.
const DISPLAY: Duration = Duration::from_millis(300);

/// Later than the launcher, which kills all of them at once. This counts when the launcher is gone too.
const LEFT_OVER: Duration = Duration::from_secs(22);
/// A process that hangs in a driver does not even end when it is killed.
const HANGS: Duration = Duration::from_secs(2);

/// Ends all roles in order: they do that by themselves when their links close.
fn end(roles: &mut [Running], watch: &mut Watch) {
    let start = Instant::now();
    let screen = roles[SCREEN].running.take().map(|(child, _)| child);
    let children: Vec<Child> = roles
        .iter_mut()
        .filter_map(|r| r.running.take())
        .map(|(child, _)| child)
        .collect();
    // Now, and not only when all have ended: that can take a while.
    watch.release();
    let mut children = children;
    let mut killed = false;
    loop {
        children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
        if children.is_empty() || start.elapsed() > LEFT_OVER + HANGS {
            break;
        }
        if !killed && start.elapsed() > LEFT_OVER {
            killed = true;
            children.iter_mut().for_each(|c| drop(c.kill()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    watch.release();
    // Nobody waits for a display that hangs. Then it cannot even be killed, and that is why there is no `wait` here.
    if let Some(mut c) = screen {
        while matches!(c.try_wait(), Ok(None)) {
            if start.elapsed() >= DISPLAY {
                let _ = c.kill();
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Runs until the launcher goes away or wants something else. Without a launcher it runs for ever.
pub fn run(options: &Options, info: Info, launcher: Option<OwnedFd>) -> io::Result<()> {
    let mut options = options.clone();
    options.info = info;
    options.given.extend(["--info".into(), info.text()]);
    crate::record("start", &options)?;
    folders(&options)?;
    let places = options.system.clone();
    let mut system = places.map(System::new).transpose()?;
    if prepare(&options)? == Images::Missing {
        options.no_images = true;
        options.given.extend(["--no-images".into(), "on".into()]);
    }
    if options.network
        && !options.is_simulated()
        && let Err(e) = network(&options)
    {
        gluur_core::log!("start: the network cannot be changed: {e}");
        options.network = false;
        options.given.extend(["--network".into(), "off".into()]);
    }
    let options = &options;
    let _held = options.hardware().start(options);
    let mut watch = Watch::new(options);
    let mut updating = Updating {
        launcher: launcher.as_ref(),
        systems: crate::boards::systems(options).and_then(Result::ok),
        role: None,
        opened: false,
        done: None,
        over: None,
        since: Instant::now(),
        wish: None,
    };
    let mut speed = UsbSpeed::new(options);
    let mut stuck = Stuck::default();
    let mut trial = Trial::new(&options.info);
    let mut looking = Looking::default();
    let mut fetching = Fetching::default();
    let mut certifying = Certifying::default();
    let mut finder = Finder::new(options.listen, options.name_file.clone());
    let now = Instant::now();
    let mut roles = NAMES.map(|name| Running {
        name,
        running: None,
        start: now,
        pause: PAUSE,
        size: None,
        again: false,
    });
    let mut again = None;
    loop {
        if let Some(next) = again.take() {
            roles[VIDEO].restart(next);
        }
        let mut new = [false; NAMES.len()];
        updating.work(options)?;
        trial.work(options, updating.systems.as_ref());
        looking.work()?;
        fetching.work(options);
        certifying.work();
        if watch.too_long() {
            gluur_core::log!("start: a power button is down for too long");
            watch.release();
            if let Some((child, _)) = &mut roles[INPUT].running {
                child.kill()?;
            }
        }
        if speed.too_long()
            && let Some((child, _)) = &mut roles[INPUT].running
        {
            gluur_core::log!("start: the input role does not let go of the USB device");
            child.kill()?;
        }
        for (role, new) in roles.iter_mut().zip(&mut new) {
            let ran = role.running.is_some();
            role.check()?;
            if ran && role.running.is_none() && role.name == "input" {
                watch.release();
            }
            if role.name == "input" && role.running.is_none() && speed.is_waiting() {
                speed.apply();
            }
            let wanted = match role.name {
                "video" => options.video,
                "net" => options.network,
                "screen" => options.screen.is_some(),
                _ => true,
            };
            if wanted && role.running.is_none() && Instant::now() >= role.start {
                if role.name == "video" && stuck.in_use(options) {
                    role.wait(false);
                    continue;
                }
                role.start = Instant::now();
                role.spawn(options)?;
                if role.name == "input" {
                    role.give(ToRole::Buttons(watch.share()));
                }
                *new = true;
            }
        }
        stuck.tell(&roles[WEB], new[WEB]);
        trial.tell(&roles[WEB], new[WEB]);
        if let Some(system) = &mut system {
            if new[WEB] {
                roles[WEB].give(system.first());
            }
            if let Some(message) = system.work() {
                roles[WEB].give(message);
            }
        }
        if new[WEB] {
            roles[WEB].give(speed.first());
        }
        if let Some(message) = speed.work() {
            roles[WEB].give(message);
        }
        if new[SCREEN] {
            finder.forget();
        }
        if let Some((_, screen)) = &roles[SCREEN].running
            && let Some(place) = finder.look()
            // Otherwise it is told next time.
            && handoff::send_to_role(screen, ToRole::Place(place.clone())).is_ok()
        {
            finder.told(place);
        }
        for i in 1..NAMES.len() {
            let both = roles[WEB].running.is_some() && roles[i].running.is_some();
            if both && (new[WEB] || new[i]) {
                connect(&roles[WEB], &roles[i])?;
            }
        }
        let wait = Duration::from_millis(200);
        // The link to the input role closes at the moment that it ends, and then a button may be down.
        let controls = [WEB, INPUT].map(|i| roles[i].running.as_ref().map(|(_, c)| c));
        let mut fds: Vec<PollFd> = Vec::new();
        for (c, flags) in controls.iter().zip([PollFlags::IN, PollFlags::empty()]) {
            fds.extend(c.map(|c| PollFd::new(c, flags)));
        }
        let video = roles[VIDEO].running.as_ref().map(|(_, c)| c);
        fds.extend(video.map(|c| PollFd::new(c, PollFlags::IN)));
        // The launcher says nothing more, but it can go away.
        fds.extend(launcher.iter().map(|l| PollFd::new(l, PollFlags::IN)));
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: wait.subsec_nanos().into(),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            r => r?,
        };
        let mut ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
        if launcher.is_some() && ready.pop() == Some(true) {
            // This closes its link, and then it ends at once.
            drop(looking);
            drop(fetching);
            drop(certifying);
            end(&mut roles, &mut watch);
            return Ok(());
        }
        if let Some(c) = video
            && ready.pop() == Some(true)
        {
            match handoff::receive_from_video(c) {
                Ok(Some(FromVideoRole::Again(next))) => again = Some(next),
                Ok(Some(FromVideoRole::Stuck(is))) => {
                    if is {
                        gluur_core::log!(
                            "start: a video driver does not answer. The device must restart; nothing else ends that"
                        );
                    }
                    stuck.set(is);
                }
                // It ends, and `check` sees that in a moment.
                Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => {
                    gluur_core::log!("start: {e}");
                    std::thread::sleep(wait);
                }
            }
        }
        if controls[1].is_some() && ready.last() == Some(&true) {
            watch.release();
            // The process is gone in a moment, and then `check` sees it.
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(control) = controls[0].filter(|_| ready[0]) else {
            continue;
        };
        match handoff::receive_from_web(control) {
            Ok(Some(FromWeb::Update(only))) => {
                let only = match only.map(|o| o.parse()).transpose() {
                    Ok(only) => only,
                    Err(()) => {
                        gluur_core::log!("start: refused a strange version");
                        continue;
                    }
                };
                // Perhaps there is not enough memory. Everything else goes on, and the web role gives up after a while.
                if let Err(e) = updating.start(&roles[WEB], options, only) {
                    gluur_core::log!("start: no update: {e}");
                }
            }
            Ok(Some(FromWeb::Look)) => {
                if let Err(e) = looking.start(&roles[WEB], options) {
                    gluur_core::log!("start: cannot look for updates: {e}");
                }
            }
            Ok(Some(FromWeb::Acme)) => {
                if let Err(e) = certifying.start(&roles[WEB], options) {
                    gluur_core::log!("start: cannot ask for a certificate: {e}");
                }
            }
            Ok(Some(FromWeb::Fetch(wanted))) => {
                if let Err(e) = fetching.start(&roles[WEB], options, &wanted) {
                    gluur_core::log!("start: cannot get the update: {e}");
                    fetching.stop();
                }
            }
            Ok(Some(FromWeb::Keep)) => updating.tell(Wish::Keep),
            Ok(Some(FromWeb::Back)) => updating.back(Wish::Back),
            Ok(Some(FromWeb::BackSystem)) => updating.back(Wish::BackSystem),
            Ok(Some(FromWeb::UsbSpeed(wish))) => {
                if speed.choose(wish) {
                    roles[INPUT].renew();
                }
            }
            Ok(Some(FromWeb::System(change))) => match &mut system {
                // A restart now could bring a system that does not know what to erase, or that is only half there.
                Some(s)
                    if matches!(change, Change::Reset { .. })
                        && (updating.is_busy() || trial.is) =>
                {
                    s.refuse("there is an update, or it is on trial");
                }
                Some(s) => s.change(&change),
                None => gluur_core::log!("start: refused a change of the system"),
            },
            // It ended; `check` sees that next time.
            Ok(None) => std::thread::sleep(wait),
            Err(e) => {
                gluur_core::log!("start: {e}");
                std::thread::sleep(wait);
            }
        }
    }
}
