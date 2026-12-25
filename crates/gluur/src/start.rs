//! Starts the roles, connects them and starts them again when one ends.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use gluur_core::handoff::{self, FromWeb, ToRole};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::Options;
use crate::sandbox::{self, Role};

const NAMES: [&str; 4] = ["web", "video", "input", "drive"];
const WEB: usize = 0;
const INPUT: usize = 2;
/// Wait this long before a role is started again.
const PAUSE: Duration = Duration::from_secs(1);

/// Starts a role. It ends when the returned socket closes.
pub fn spawn(name: &str, options: &Options) -> io::Result<(Child, OwnedFd)> {
    let (ours, theirs) = handoff::pair()?;
    let child = Command::new(std::env::current_exe()?)
        .args(["role", name])
        .args(&options.given)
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
}

impl Running {
    fn spawn(&mut self, options: &Options) -> io::Result<()> {
        self.running = Some(spawn(self.name, options)?);
        Ok(())
    }

    fn give(&self, message: ToRole) {
        if let Some((_, control)) = &self.running {
            // If this fails, the role has just ended, and it gets a new link after its restart.
            let _ = handoff::send_to_role(control, message);
        }
    }

    /// Notices the end of the process.
    fn check(&mut self) -> io::Result<()> {
        if let Some((child, _)) = &mut self.running
            && let Some(status) = child.try_wait()?
        {
            gluur_core::log!("start: the {} role ended ({status})", self.name);
            self.running = None;
            self.start = Instant::now() + PAUSE;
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
    let sim = options.board == "sim";
    folder(&web)?;
    folder(&state.join(sandbox::NOTHING))?;
    for f in ["proc", sandbox::DRIVES[0], sandbox::DRIVES[1]] {
        folder(&state.join(sandbox::DRIVE).join(f))?;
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
    if !sim {
        encoder_firmware(&state.join("video"))?;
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

/// The buttons of a real board.
pub fn buttons(options: &Options) -> io::Result<board_sg2002::Buttons> {
    let places = match &options.buttons_at {
        Some(f) => board_sg2002::Places {
            lines: f.clone(),
            kind: f.join("hw"),
        },
        None => board_sg2002::Places::default(),
    };
    board_sg2002::Buttons::open(&places, &options.board)
}

/// Lets go of the buttons when the input role cannot: the kernel leaves a line as it is when a process ends.
struct Watch {
    buttons: Option<board_sg2002::Buttons>,
    down: Option<Instant>,
}

/// Longer than the longest press.
const TOO_LONG: Duration = Duration::from_millis(7500);

impl Watch {
    fn new(options: &Options) -> Self {
        // The input role says why there are none.
        let buttons = buttons(options).ok();
        let down = None;
        Watch { buttons, down }
    }

    fn release(&mut self) {
        self.down = None;
        if let Some(Err(e)) = self.buttons.as_mut().map(|b| b.release()) {
            gluur_core::log!("start: cannot let go of the power buttons: {e}");
        }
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

/// Makes what the roles find when they start. Without the USB device or the mounts the rest still works.
fn prepare(options: &Options) -> io::Result<()> {
    if !sandbox::is_root() {
        return Ok(());
    }
    let sim = options.board == "sim";
    let bind = options.images.as_deref();
    if sim && bind.is_none() {
        return Ok(());
    }
    if let Err(e) = sandbox::own_mounts() {
        let text = format!("no own view of the file system: {e}");
        return if bind.is_some() {
            Err(io::Error::other(text))
        } else {
            gluur_core::log!("start: no virtual drive: {text}");
            Ok(())
        };
    }
    if let Some(from) = bind {
        images(from)?;
        rustix::mount::mount_bind(from, options.state.join("web/images"))?;
    }
    if sim {
        return Ok(());
    }
    let device = match options.usb {
        None => {
            gluur_core::log!(
                "start: no keyboard, mouse and drive for the computer, because --usb-id is missing"
            );
            None
        }
        Some(id) => {
            let serial = serial(&options.state.join("usb-serial"))?;
            let drive_user = Role::Drive.id();
            let d = gluur_usb::Device {
                id,
                serial,
                drive_user,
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
    Ok(())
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
fn encoder_firmware(root: &Path) -> io::Result<()> {
    use std::fs::{Permissions, set_permissions};
    let file = root.join(sandbox::FIRMWARE.trim_start_matches('/'));
    let folder = file.parent().unwrap_or(root);
    std::fs::create_dir_all(folder)?;
    for f in folder.ancestors().take_while(|f| f.starts_with(root)) {
        set_permissions(f, Permissions::from_mode(0o755))?;
    }
    match std::fs::read(sandbox::FIRMWARE) {
        Ok(new) => {
            if std::fs::read(&file).ok().as_ref() != Some(&new) {
                std::fs::write(&file, new)?;
            }
            set_permissions(&file, Permissions::from_mode(0o644))
        }
        Err(e) => {
            gluur_core::log!(
                "start: the encoder will not work: {}: {e}",
                sandbox::FIRMWARE
            );
            Ok(())
        }
    }
}

fn connect(web: &Running, other: &Running) -> io::Result<()> {
    let ((a, b), message): (_, fn(OwnedFd) -> ToRole) = match other.name {
        "video" => (handoff::stream_pair()?, ToRole::Video),
        "input" => (handoff::stream_pair()?, ToRole::Input),
        _ => (handoff::pair()?, ToRole::Drive),
    };
    web.give(message(a));
    other.give(message(b));
    Ok(())
}

pub fn run(options: &Options) -> io::Result<()> {
    crate::record("start", options)?;
    folders(options)?;
    prepare(options)?;
    let mut watch = Watch::new(options);
    let now = Instant::now();
    let mut roles = NAMES.map(|name| Running {
        name,
        running: None,
        start: now,
    });
    loop {
        let mut new = [false; NAMES.len()];
        if watch.too_long() {
            gluur_core::log!("start: a power button is down for too long");
            watch.release();
            if let Some((child, _)) = &mut roles[INPUT].running {
                child.kill()?;
            }
        }
        for (role, new) in roles.iter_mut().zip(&mut new) {
            let ran = role.running.is_some();
            role.check()?;
            if ran && role.running.is_none() && role.name == "input" {
                watch.release();
            }
            if role.running.is_none() && Instant::now() >= role.start {
                role.spawn(options)?;
                *new = true;
            }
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
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: wait.subsec_nanos().into(),
        };
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            r => r?,
        };
        let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
        if controls[1].is_some() && ready.last() == Some(&true) {
            watch.release();
            // The process is gone in a moment, and then `check` sees it.
            std::thread::sleep(Duration::from_millis(5));
        }
        let Some(control) = controls[0].filter(|_| ready[0]) else {
            continue;
        };
        match handoff::receive_from_web(control) {
            // On a device this goes to the small screen.
            Ok(Some(FromWeb::ShowCode(code))) => println!("Setup code: {code}"),
            Ok(Some(FromWeb::HideCode)) => println!("The setup code is no longer needed."),
            // It ended; `check` sees that next time.
            Ok(None) => std::thread::sleep(wait),
            Err(e) => {
                gluur_core::log!("start: {e}");
                std::thread::sleep(wait);
            }
        }
    }
}
