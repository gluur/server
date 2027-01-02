//! The roles, as seen from their own process. Standard input is the link to the starting process.

use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use gluur_core::board::{InputSink, Network, PowerButtons, PowerSupply, VideoSource, VirtualDrive};
use gluur_core::handoff::{self, FromVideoRole, ToRole};
use gluur_core::input::{Grip, Held, ToInput};
use gluur_core::link::{self, Inbox, Message};
use gluur_core::media::{self, DriveState, Problem, ToDrive};
use gluur_core::net::ToNet;
use gluur_core::power::{Button, FromInput, Patience, PowerState, Presser, SupplyAsk, Usb};
use gluur_core::video::{FromVideo, ToVideo};
use gluur_core::{busy, steps};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::net::SendFlags;

use crate::sandbox::{self, Layers, Place, Role};
use crate::{Options, boards, fetch, screen};

pub fn run(role: &str, options: &Options) -> io::Result<()> {
    if let Some(path) = &options.steps {
        steps::open(path, role)?;
    }
    steps::mark("the role starts");
    let layers = options.trial.map_or(
        Layers {
            filter: options.filter,
            ..Layers::ALL
        },
        |t| t.layers,
    );
    sandbox::begin()?;
    let control = io::stdin().as_fd().try_clone_to_owned()?;
    // Each role first opens what it needs, then gives up its rights, and only then listens to anybody.
    match role {
        "web" => {
            let place = Place::new(Role::Web, options);
            let crypto = options.hardware().crypto().filter(|_| options.engine);
            if let Some(c) = &crypto
                && let Err(e) = (c.prepare)(gluur_web::VIEWERS)
            {
                gluur_core::log!("web: no crypto engine, so in software: {e}");
            }
            let web = gluur_web::Web::new(gluur_web::Config {
                listen: options.listen,
                http_port: options.http_port,
                rtc_port: options.rtc_port,
                state: place.inside.clone(),
                images: match &options.images {
                    _ if options.no_images => None,
                    // For root it is mounted into the folder of the role.
                    Some(f) if !sandbox::is_root() => Some(f.clone()),
                    _ => Some(place.inside.join("images")),
                },
                control,
                board: options.board.clone(),
                hour: options.look.as_ref().map_or(gluur_web::HOUR, |l| l.1),
                info: options.info,
                system: options.system.is_some(),
                power: options.hardware().has_power(),
                test_keys: crate::TEST_KEYS && !options.update_keys.is_empty(),
                network: options.network,
                screen: options.screen.is_some(),
                screen_button: options
                    .screen
                    .as_ref()
                    .is_some_and(screen::Wiring::has_button),
                screen_touch: options
                    .screen
                    .as_ref()
                    .is_some_and(screen::Wiring::is_touched),
                quality: options.choice,
                crypto: crypto.map(|c| c.open),
                groups: options.groups,
            })?;
            // The group of an image may read it: the drive role is in it.
            rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o027));
            sandbox::enter(&place, layers)?;
            web.run()
        }
        "video" => {
            sandbox::ignore_signals()?;
            sandbox::check_firmware(options, layers)?;
            let mut source = options.hardware().video(options)?;
            sandbox::enter(&Place::new(Role::Video, options), layers)?;
            source.confined();
            tell_when_stuck(&control)?;
            steps::mark("ready");
            let result = video(&control, &mut *source);
            steps::mark("take the video down");
            drop(source);
            steps::mark("the role ends");
            result
        }
        "input" => {
            // A power button must not stay down, so this role also ends only when its link closes.
            sandbox::ignore_signals()?;
            // The first message, before the rights are gone.
            let lines = match handoff::receive_in_role(&control)? {
                None => return Ok(()),
                Some(ToRole::Buttons(lines)) => lines,
                Some(_) => return Err(io::Error::other("unexpected first message")),
            };
            let mut hands = hands(options, lines)?;
            sandbox::enter(&Place::new(Role::Input, options), layers)?;
            // An earlier process of this role may have been killed with something down.
            hands.release()?;
            let result = input(&control, &mut hands);
            hands.release().and(result)
        }
        "drive" => {
            let place = Place::new(Role::Drive, options);
            let mut drive = virtual_drive(options, &place)?;
            sandbox::enter(&place, layers)?;
            match &mut drive {
                Some(d) => use_drive(&control, &mut **d),
                None => idle(&control),
            }
        }
        "update" => {
            let place = Place::new(Role::Update, options);
            // The role cannot reach this file when there are two systems, because it counts for both.
            let versions = options.versions.as_deref();
            let retired = gluur_update::package::retired(versions.unwrap_or(&place.inside))
                .map_err(|_| io::Error::other("the list of the ended keys cannot be read"))?;
            // Root starts these files, so nobody else may write them.
            rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
            sandbox::enter(&place, layers)?;
            update(&control, options, &place, &retired)
        }
        "look" => {
            let instead = options.look.as_ref().map(|l| &l.0);
            // This is all that it ever reads from a file.
            let look = gluur_look::Look::new("/etc/resolv.conf".as_ref(), instead);
            // A picture that somebody watches is more important than a file.
            let _ = rustix::process::nice(10);
            sandbox::enter(&Place::new(Role::Look, options), layers)?;
            look_for_updates(control, look, options)
        }
        "acme" => {
            let way = gluur_acme::Way {
                resolvers: match &options.look {
                    Some((instead, _)) => vec![instead.resolver],
                    // Without one an address still works.
                    None => gluur_look::small_file("/etc/resolv.conf".as_ref())
                        .map_or_else(|_| Vec::new(), |t| gluur_look::dns::resolvers(&t)),
                },
                to_itself: options.look.is_some(),
            };
            let _ = rustix::process::nice(10);
            sandbox::enter(&Place::new(Role::Acme, options), layers)?;
            get_certificate(control, &way, options)
        }
        "net" => {
            let place = Place::new(Role::Net, options);
            let simulated = options
                .is_simulated()
                .then(|| boards::simulated_network(options))
                .transpose()?;
            rustix::process::umask(rustix::fs::Mode::from_raw_mode(0o022));
            sandbox::enter(&place, layers)?;
            let (system, folder): (Box<dyn Network>, _) = match simulated {
                Some(s) => (s, place.inside),
                None => {
                    let folder = place.inside.join(sandbox::NET_SETTINGS);
                    let country = gluur_net::country(&folder);
                    let linux = gluur_net::Linux::new(&place.inside, country)?;
                    (Box::new(linux), folder)
                }
            };
            let keeper = gluur_net::Keeper::new(system, &folder, options.network_trial);
            net(&control, keeper)
        }
        "screen" => {
            // It turns the display off at the end, so it ends only when its link closes.
            sandbox::ignore_signals()?;
            let parts = screen::open(options).ok_or_else(|| io::Error::other("no display"))?;
            sandbox::enter(&Place::new(Role::Screen, options), layers)?;
            screen::run(&control, parts, options)
        }
        _ => Err(io::Error::other("unknown role")),
    }
}

/// How often the helpers of the network are looked at.
const HELPERS: Duration = Duration::from_secs(2);

/// Answers the web role. It ends when the starting process goes away, and then the network stays as it is.
fn net(control: &OwnedFd, mut keeper: gluur_net::Keeper) -> io::Result<()> {
    let mut link: Option<Link<ToNet>> = None;
    loop {
        let now = Instant::now();
        let next = keeper.next().map(|t| t.saturating_duration_since(now));
        if !wait(
            control,
            &mut link,
            Some(next.unwrap_or(HELPERS).min(HELPERS)),
        )? {
            return Ok(());
        }
        keeper.work(Instant::now());
        while let Some(message) = next_message(&mut link, "net") {
            let answer = keeper.answer(message, Instant::now());
            if let Some(l) = &mut link
                && link::send(&mut l.socket, &answer).is_err()
            {
                link = None;
            }
        }
    }
}

/// A sender that says nothing for so long is gone.
const SILENT: Timespec = Timespec {
    tv_sec: 30,
    tv_nsec: 0,
};

/// Reads from the web role, but not for ever.
struct Patient(File);

impl io::Read for Patient {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let mut fds = [PollFd::new(&self.0, PollFlags::IN)];
        if poll(&mut fds, Some(&SILENT))? == 0 {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.0.read(to)
    }
}

/// The longest time for a look, whatever the other side does.
const LOOK_TIME: Duration = Duration::from_secs(60);

/// Finds out whether there is an update, tells the web role, and ends. A problem is normal here: the device may have no way to the internet,
/// or no right time yet. The web role tries again later.
fn look_for_updates(
    control: OwnedFd,
    look: io::Result<gluur_look::Look>,
    options: &Options,
) -> io::Result<()> {
    use gluur_update::releases::{Running, newest};
    let mut first = handoff::receive_in_role(&control)?;
    let mut task = None;
    if let Some(ToRole::Task(text)) = first {
        let bad = || io::Error::other("a strange task");
        task = Some(fetch::Task::read(&text).ok_or_else(bad)?);
        first = handoff::receive_in_role(&control)?;
    }
    let Some(ToRole::Look(web)) = first else {
        return Ok(());
    };
    // The network can take its time, but nobody waits for this role when the server ends, or when somebody turns this off.
    let (asks, start) = (web.try_clone()?, control.try_clone()?);
    let time = task.as_ref().map_or(LOOK_TIME, fetch::Task::time);
    std::thread::spawn(move || {
        let mut fds = [&control, &asks].map(|l| PollFd::new(l, PollFlags::IN));
        let most = Timespec {
            tv_sec: time.as_secs() as i64,
            tv_nsec: 0,
        };
        if poll(&mut fds, Some(&most)) == Ok(0) {
            gluur_core::log!("look: this time it took too long");
        }
        std::process::exit(0)
    });
    let now = Running {
        server: options.info.version,
        system: options.info.system,
    };
    let look = match look {
        Ok(l) => l,
        Err(e) => {
            gluur_core::log!("look: no name server: {e}");
            if task.is_some() {
                let _ = io::Write::write_all(&mut ToWeb(&web), b"no network\n");
            }
            return Ok(());
        }
    };
    // The only connection of this process.
    let connect = |host: &str| {
        let site = look.connect(host)?;
        if options.filter {
            sandbox::no_more_connections()
                .map_err(|e| gluur_look::Problem::new(gluur_look::Trouble::Network, e))?;
        }
        Ok::<_, gluur_look::Problem>(site)
    };
    if let Some(task) = task {
        fetch_update(&start, &web, &look, options, &now, &task, connect);
        return Ok(());
    }
    let find = || -> Result<_, fetch::Why> {
        let list = look.list(connect(gluur_look::LIST)?)?;
        newest(&list, &options.board, &now).ok_or_else(fetch::Why::no_list)
    };
    match find() {
        Ok(found) => {
            let lines: String = found.iter().map(|r| format!("{r}\n")).collect();
            let text = format!("ok\n{lines}");
            // The web role may be gone.
            let _ = rustix::net::send(&web, text.as_bytes(), SendFlags::NOSIGNAL);
        }
        Err(e) => gluur_core::log!("look: no list of updates this time: {e}"),
    }
    Ok(())
}

/// The longest time for a certificate. The work itself has a shorter one, see `gluur_acme`.
const CERTIFICATE: Duration = Duration::from_secs(300);

/// Does one job at the ACME server of the owner, and ends. The web role says which one, and hears how it goes.
fn get_certificate(control: OwnedFd, way: &gluur_acme::Way, options: &Options) -> io::Result<()> {
    let Some(ToRole::Acme(web)) = handoff::receive_in_role(&control)? else {
        return Ok(());
    };
    let asks = web.try_clone()?;
    std::thread::spawn(move || {
        // The web role also writes, so of that link only the end counts.
        let mut fds = [
            PollFd::new(&control, PollFlags::IN),
            PollFd::new(&asks, PollFlags::empty()),
        ];
        let most = Timespec {
            tv_sec: CERTIFICATE.as_secs() as i64,
            tv_nsec: 0,
        };
        if poll(&mut fds, Some(&most)) == Ok(0) {
            gluur_core::log!("acme: this time it took too long");
        }
        std::process::exit(0)
    });
    let mut from = io::BufReader::new(File::from(web.try_clone()?));
    gluur_acme::run(&mut from, &mut ToWeb(&web), way, || {
        if options.filter {
            sandbox::no_more_connections()?;
        }
        Ok(())
    });
    Ok(())
}

/// Writes to the web role, which may be gone.
struct ToWeb<'a>(&'a OwnedFd);

impl io::Write for ToWeb<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Ok(rustix::net::send(self.0, data, SendFlags::NOSIGNAL)?)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// One step on the way to the update that a person chose. See [`fetch`].
fn fetch_update(
    start: &OwnedFd,
    web: &OwnedFd,
    look: &gluur_look::Look,
    options: &Options,
    now: &gluur_update::releases::Running,
    task: &fetch::Task,
    connect: impl Fn(&str) -> Result<std::net::TcpStream, gluur_look::Problem>,
) {
    use fetch::{Found, Task, Why};
    use gluur_update::releases::find;
    use std::io::Write;
    let mut begun = false;
    let mut work = || -> Result<Option<Found>, Why> {
        let site = connect(task.host())?;
        match task {
            Task::List(wanted) => {
                let list = look.list(site)?;
                let found = find(&list, &options.board, now, wanted).ok_or_else(Why::no_list)?;
                let (_, file) = found.ok_or(Why::Unlisted)?;
                let file = file.ok_or(Why::NoFile)?;
                // If this fails, nobody waits any more, and then this process ends.
                let _ = writeln!(ToWeb(web), "ok {} {}", file.size, file.sha256);
                Ok(Some(Found::File(file)))
            }
            Task::Ask(wanted, file) => {
                let place = look.place(site, &fetch::path(wanted, file))?;
                Ok(Some(Found::Place(place)))
            }
            Task::Get(size, place) => {
                let mut to = Begun(ToWeb(web), &mut begun);
                look.file(site, place, *size, b"data\n", &mut to)?;
                Ok(None)
            }
        }
    };
    match work() {
        Ok(Some(found)) => {
            let _ = gluur_update::link::send(start, &found.to_string());
        }
        Ok(None) => {}
        Err(why) => {
            gluur_core::log!("look: no update: {why}");
            // In the middle of a file the web role sees that it ends too early.
            if !begun {
                let _ = writeln!(ToWeb(web), "no {}", why.word());
            }
        }
    }
}

/// Knows whether something was written.
struct Begun<'a>(ToWeb<'a>, &'a mut bool);

impl io::Write for Begun<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        *self.1 = true;
        self.0.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Asks the starting process for what this role cannot do.
struct Asking<'a>(&'a OwnedFd);

impl Asking<'_> {
    fn ask(&self, what: &gluur_update::link::Report) -> io::Result<ToRole> {
        gluur_update::link::send(self.0, &what.text())?;
        self.next()
    }

    fn next(&self) -> io::Result<ToRole> {
        let next = handoff::receive_in_role(self.0)?;
        next.ok_or_else(|| io::Error::other("the starting process is gone"))
    }
}

/// The reason in an answer that should have been something else.
fn refusal(answer: io::Result<ToRole>) -> gluur_update::package::Problem {
    use gluur_update::package::Problem;
    let known = |n| Problem::ALL.into_iter().find(|p| *p as u8 == n);
    match answer {
        Ok(ToRole::Answer(n)) => known(n).unwrap_or(Problem::Storage),
        Ok(_) => Problem::Storage,
        Err(e) => {
            gluur_core::log!("update: {e}");
            Problem::Storage
        }
    }
}

impl gluur_update::package::Helper for Asking<'_> {
    fn open(&mut self, sizes: [u64; 2]) -> Result<[File; 2], gluur_update::package::Problem> {
        let part = |answer| match answer {
            Ok(ToRole::Part(fd)) => Ok(File::from(fd)),
            other => Err(refusal(other)),
        };
        let kernel = part(self.ask(&gluur_update::link::Report::Open(sizes)))?;
        Ok([kernel, part(self.next())?])
    }

    fn retire(&mut self, keys: &[String]) -> Result<(), gluur_update::package::Problem> {
        for k in keys {
            match self.ask(&gluur_update::link::Report::Retire(k.clone())) {
                Ok(ToRole::Answer(0)) => {}
                other => return Err(refusal(other)),
            }
        }
        Ok(())
    }
}

/// Checks and installs one update.
fn update(
    control: &OwnedFd,
    options: &Options,
    place: &Place,
    retired: &[String],
) -> io::Result<()> {
    use gluur_update::link::{self, Report};
    use gluur_update::package::{Device, Installed, install};
    let mut first = handoff::receive_in_role(control)?;
    let mut wanted = None;
    if let Some(ToRole::Task(text)) = first {
        let only = text.parse().ok();
        wanted = Some(only.ok_or_else(|| io::Error::other("a strange task"))?);
        first = handoff::receive_in_role(control)?;
    }
    let Some(ToRole::Update(from)) = first else {
        return Ok(());
    };
    let mut from = Patient(from.into());
    let info = &options.info;
    let device = Device {
        keys: &options.update_keys,
        board: &options.board,
        server: info.version,
        system: info.system,
        versions: &place.inside,
        retired,
        wanted,
    };
    let done = install(&mut from, &device, &mut Asking(control));
    let answer = match done {
        Ok(Installed::Server(v)) => [b"\0server ", v.to_string().as_bytes()].concat(),
        Ok(Installed::System(v)) => [b"\0system ", v.to_string().as_bytes()].concat(),
        Err(p) => vec![p as u8],
    };
    // The browser may be gone. That changes nothing.
    let _ = rustix::net::send(&from.0, &answer, SendFlags::NOSIGNAL);
    match done {
        Ok(Installed::Server(v)) => {
            gluur_core::log!("update: version {v} is installed");
            link::send(control, &Report::Server(v).text())
        }
        Ok(Installed::System(v)) => {
            gluur_core::log!("update: system {v} is written and checked");
            link::send(control, &Report::System(v).text())
        }
        Err(p) => {
            gluur_core::log!("update: refused: {p:?}");
            Ok(())
        }
    }
}

/// How long the end of the input role may take to release all keys.
const LAST_WORDS: Duration = Duration::from_millis(60);

/// Everything with which the input role touches the attached computer.
struct Hands {
    sink: Box<dyn InputSink>,
    buttons: Option<Box<dyn PowerButtons>>,
    /// It stays as it is when this role ends.
    supply: Option<Box<dyn PowerSupply>>,
}

impl Hands {
    fn release(&mut self) -> io::Result<()> {
        // All of them, also when one fails.
        let mut result = Ok(());
        if let Some(b) = &mut self.buttons {
            for button in Button::ALL {
                result = result.and(b.set(button, false));
            }
        }
        let start = Instant::now();
        result = result.and(self.sink.send(&ToInput::Release, start));
        // The computer may take a moment to fetch what was sent before. If it does not, there is no one to wait for.
        while let Some(t) = self.sink.next()
            && start.elapsed() < LAST_WORDS
        {
            std::thread::sleep(t.saturating_duration_since(Instant::now()));
            result = result.and(self.sink.work(Instant::now()));
        }
        result
    }
}

fn hands(options: &Options, lines: Option<OwnedFd>) -> io::Result<Hands> {
    if options.is_simulated() {
        let s = boards::simulated_input(options)?;
        return Ok(Hands {
            sink: s.input,
            buttons: s.buttons,
            supply: s.supply,
        });
    }
    let board = options.hardware();
    // Either the buttons are at this line, or the board in the supply.
    let mut lines = lines;
    let supply = match board.has_supply(options) {
        true => lines.take().and_then(|l| board.supply(l)),
        false => None,
    };
    let buttons: Option<Box<dyn PowerButtons>> = if !board.has_power() {
        None
    } else if board.shares_buttons() {
        // The starting process has said why there are none.
        lines.and_then(|l| board.shared_buttons(l, options))
    } else {
        match board.buttons(options) {
            Ok(b) => Some(b),
            Err(e) => {
                gluur_core::log!("input: no power buttons: {e}");
                None
            }
        }
    };
    let tuning = gluur_usb::Tuning {
        key_pace: options.key_pace,
    };
    let hid = match options.usb {
        Some(_) => gluur_usb::open_hid(tuning),
        // As the owner wants it.
        None => {
            return Ok(Hands {
                sink: Box::new(Nothing),
                buttons,
                supply,
            });
        }
    };
    let sink: Box<dyn InputSink> = match hid {
        Ok(h) => Box::new(h),
        Err(e) => {
            gluur_core::log!("input: no keyboard and mouse: {e}");
            Box::new(Nothing)
        }
    };
    Ok(Hands {
        sink,
        buttons,
        supply,
    })
}

struct Nothing;

impl InputSink for Nothing {
    fn send(&mut self, _: &ToInput, _: Instant) -> io::Result<()> {
        Ok(())
    }

    fn usb(&self) -> Option<Usb> {
        None
    }
}

fn virtual_drive(options: &Options, place: &Place) -> io::Result<Option<Box<dyn VirtualDrive>>> {
    if options.is_simulated() {
        return boards::simulated_drive(options).map(Some);
    }
    // From the outside, because the role does not have its new root folder yet.
    let folder = options.state.join(sandbox::DRIVE);
    let there = sandbox::DRIVES
        .iter()
        .all(|d| folder.join(d).join("file").exists());
    let folders = sandbox::DRIVES.map(|d| place.inside.join(d));
    let disk =
        || -> Box<dyn VirtualDrive> { Box::new(gluur_usb::Disk::new(folders, options.large_cd)) };
    Ok((options.usb.is_some() && there).then(disk))
}

/// A role without work still waits for its end; otherwise it would be started again and again.
fn idle(control: &OwnedFd) -> io::Result<()> {
    while handoff::receive_in_role(control)?.is_some() {}
    Ok(())
}

/// The socket to the web role, with the messages that came in so far.
struct Link<M> {
    socket: UnixStream,
    inbox: Inbox<M>,
    /// Nothing was done with it yet. Within one wait an old link can close and a new one come.
    new: bool,
}

/// Waits until something can be read from the link or from the starting process, which may hand over a new link.
/// `Ok(false)` means that this role must end.
fn wait<M: Message>(
    control: &OwnedFd,
    link: &mut Option<Link<M>>,
    timeout: Option<Duration>,
) -> io::Result<bool> {
    let mut fds = vec![PollFd::new(control, PollFlags::IN)];
    if let Some(l) = link {
        fds.push(PollFd::new(&l.socket, PollFlags::IN));
    }
    let timeout = timeout.map(|t| Timespec {
        tv_sec: t.as_secs() as i64,
        tv_nsec: t.subsec_nanos().into(),
    });
    match poll(&mut fds, timeout.as_ref()) {
        Err(rustix::io::Errno::INTR) => return Ok(true),
        r => r?,
    };
    let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
    if ready.get(1) == Some(&true)
        && let Some(l) = link
        && !matches!(l.inbox.fill(&mut l.socket), Ok(true))
    {
        *link = None;
    }
    if ready[0] {
        match handoff::receive_in_role(control)? {
            None => return Ok(false),
            Some(
                ToRole::Drive(_)
                | ToRole::Update(_)
                | ToRole::VideoStuck(_)
                | ToRole::Buttons(_)
                | ToRole::Screen(_)
                | ToRole::Place(_)
                | ToRole::Part(_)
                | ToRole::Look(_)
                | ToRole::Fetch(_)
                | ToRole::Acme(_)
                | ToRole::Task(_)
                | ToRole::System(_)
                | ToRole::UsbSpeed(_)
                | ToRole::Kept
                | ToRole::Answer(_),
            ) => {}
            Some(ToRole::Video(fd) | ToRole::Input(fd) | ToRole::Net(fd)) => {
                *link = Some(Link {
                    socket: fd.into(),
                    inbox: Inbox::default(),
                    new: true,
                });
            }
        }
    }
    Ok(true)
}

/// The next message. A link with a bad message is closed; the starting process does not make a new one, because then the web role
/// is broken or was taken over, and it can only come back by a restart.
fn next_message<M: Message>(link: &mut Option<Link<M>>, role: &str) -> Option<M> {
    match link.as_mut()?.inbox.next() {
        Ok(m) => m,
        Err(e) => {
            gluur_core::log!("{role}: refused a message from the web role: {e}");
            *link = None;
            None
        }
    }
}

const RETRY: Duration = Duration::from_secs(2);

/// Requests to the video drivers take a second at most. s9-encoder-start.md, 3.
const STUCK: Duration = Duration::from_secs(2);

/// Tells the starting process when a driver does not answer. The role itself cannot do that any more, and it cannot end either.
fn tell_when_stuck(control: &OwnedFd) -> io::Result<()> {
    let to = control.try_clone()?;
    let mut told = false;
    std::thread::Builder::new().spawn(move || {
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let stuck = busy::longer_than(STUCK);
            if stuck != told && handoff::send_from_video(&to, FromVideoRole::Stuck(stuck)).is_ok() {
                told = stuck;
            }
        }
    })?;
    Ok(())
}

fn video(control: &OwnedFd, source: &mut dyn VideoSource) -> io::Result<()> {
    let mut link: Option<Link<ToVideo>> = None;
    let (mut watched, mut complete) = (false, false);
    // The screen on the device shows small pictures, so capture goes on for that too.
    let mut small = None;
    let (mut told, mut told_sent) = (None, None);
    // The starting process was asked for a new start, and ends us in a moment.
    let mut leaving = false;
    // After an error, wait before the next try, longer each time. Capture goes on: to start and stop it again and again is a risk.
    let (mut next_try, mut pause_after_error) = (Instant::now(), RETRY);
    loop {
        // While somebody watches, the wait is inside `next_picture`.
        let try_now = (watched || small.is_some()) && Instant::now() >= next_try;
        let pause = if try_now {
            Duration::ZERO
        } else {
            Duration::from_millis(500)
        };
        if !wait(control, &mut link, Some(pause))? {
            return Ok(());
        }
        if link.as_mut().is_none_or(|l| std::mem::take(&mut l.new)) {
            (told, told_sent) = (None, None);
            if watched || small.is_some() {
                (watched, small) = (false, None);
                source.want_small(None);
                source.pause();
            }
        }
        // Of several choices only the last one counts, because each needs a new encoder.
        let mut chosen = None;
        while let Some(m) = next_message(&mut link, "video") {
            match m {
                ToVideo::Quality(q) => chosen = Some(q),
                ToVideo::Start => (watched, complete) = (true, true),
                ToVideo::Stop => {
                    watched = false;
                    if small.is_none() {
                        source.pause();
                    }
                }
                ToVideo::Small(room) => {
                    if small.is_some() && room.is_none() && !watched {
                        source.pause();
                    }
                    small = room;
                    source.want_small(room);
                }
                ToVideo::Keyframe => complete = true,
            }
        }
        if let Some(q) = chosen {
            source.set_rate(q.rate());
        }
        let Some(l) = &mut link else { continue };
        if watched
            && !leaving
            && let Some(next) = source.start_again()
        {
            handoff::send_from_video(control, FromVideoRole::Again(next))?;
            leaving = true;
        }
        if leaving {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        let signal = source.signal();
        let mut sent = Ok(());
        if told != Some(signal) {
            told = Some(signal);
            sent = link::send(&mut l.socket, &FromVideo::Signal(signal));
        }
        let comes = source.sent();
        if told_sent != Some(comes) && sent.is_ok() {
            told_sent = Some(comes);
            sent = link::send(&mut l.socket, &FromVideo::Sent(comes));
        }
        if (watched || small.is_some()) && sent.is_ok() && Instant::now() >= next_try {
            match source.next_picture(complete, Duration::from_millis(100)) {
                Ok(Some(p)) => {
                    complete = false;
                    pause_after_error = RETRY;
                    if watched {
                        sent = link::send(&mut l.socket, &FromVideo::Picture(p));
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    gluur_core::log!("video: {e}; next try in {} s", pause_after_error.as_secs());
                    source.pause();
                    complete = true;
                    next_try = Instant::now() + pause_after_error;
                    pause_after_error = (2 * pause_after_error).min(16 * RETRY);
                }
            }
            if sent.is_ok()
                && let Some(s) = source.small()
            {
                sent = link::send(&mut l.socket, &FromVideo::Small(s));
            }
        }
        if sent.is_err() {
            link = None;
        }
    }
}

/// The web role lets go of keys after three seconds without a sign of life from the page. This is for a web role that hangs.
const SILENCE: Duration = Duration::from_secs(5);
/// How often to look at the power light and the USB port. A light can blink several times in a second.
const LOOK: Duration = Duration::from_millis(130);

fn input(control: &OwnedFd, hands: &mut Hands) -> io::Result<()> {
    let mut link: Option<Link<ToInput>> = None;
    let mut held = Held::default();
    let mut grip = Grip::default();
    // Something was sent after the last release.
    let mut used = false;
    let mut presser = Presser::default();
    let mut told = None;
    let mut told_usb = None;
    let mut told_locks = None;
    let (mut switched, mut set) = (Patience::default(), Patience::default());
    let mut told_supply = None;
    loop {
        let now = Instant::now();
        let next = [
            presser.next(now),
            held.since().map(|t| t + SILENCE),
            grip.next(),
            link.is_some().then(|| now + LOOK),
            hands.sink.next(),
        ];
        let next = next.into_iter().flatten().min();
        let pause = next.map(|t| t.saturating_duration_since(now));
        if !wait(control, &mut link, pause)? {
            return Ok(());
        }
        let now = Instant::now();
        // First of all, so that nothing below can make a press longer.
        if let (Some(button), Some(b)) = (presser.end(now), &mut hands.buttons) {
            b.set(button, false)?;
        }
        let new = link.as_mut().is_some_and(|l| std::mem::take(&mut l.new));
        if new {
            (told, told_usb, told_locks) = (None, None, None);
            told_supply = None;
        }
        // Without the web role nobody can let go of a key any more. A press of the power button goes on: it ends by itself, and a
        // long press that is cut off would be a short one, which means something else.
        // The same for a long text that is still being typed.
        if held.since().is_some_and(|t| now >= t + SILENCE) {
            (held, used) = (Held::default(), false);
            hands.sink.send(&grip.pass(ToInput::Silent, now), now)?;
        }
        if new && used {
            (held, used, grip) = (Held::default(), false, Grip::default());
            hands.sink.send(&ToInput::Release, now)?;
        }
        while let Some(m) = next_message(&mut link, "input") {
            match (m, &mut hands.buttons) {
                // The page does not offer it.
                (ToInput::Press(p), Some(b)) if !b.has(p.button()) => {}
                (ToInput::Press(p), Some(b)) => {
                    if presser.ask(p, now) {
                        gluur_core::log!("input: {p:?} press, {:?} button", p.button());
                        b.press(p)?;
                    }
                }
                (ToInput::Press(_), None) => {}
                (ToInput::Supply(ask), _) => {
                    let Some(s) = &mut hands.supply else { continue };
                    let patience = match ask {
                        SupplyAsk::Switch(_) => &mut switched,
                        SupplyAsk::AfterCut(_) => &mut set,
                    };
                    if patience.allows(now) {
                        gluur_core::log!("input: power supply: {ask:?}");
                        if let Err(e) = s.ask(ask) {
                            gluur_core::log!("input: the power supply does not listen: {e}");
                        }
                    }
                }
                (m, _) => {
                    held.note(&m, now);
                    used = !matches!(m, ToInput::Release | ToInput::Silent);
                    hands.sink.send(&grip.pass(m, now), now)?;
                }
            }
        }
        // After what came meanwhile.
        if let Some(m) = grip.late(now) {
            hands.sink.send(&m, now)?;
        }
        // The link may just have closed because of a bad message.
        if link.is_none() && used {
            (held, used, grip) = (Held::default(), false, Grip::default());
            hands.sink.send(&ToInput::Release, now)?;
        }
        hands.sink.work(now)?;
        let Some(l) = &mut link else { continue };
        let state = hands.buttons.as_mut().map(|b| PowerState {
            computer: b.computer(now),
            busy: presser.busy(now),
            power: b.has(Button::Power),
            reset: b.has(Button::Reset),
        });
        if told != Some(state) {
            told = Some(state);
            if !tell(&l.socket, &FromInput::Power(state)) {
                link = None;
                continue;
            }
        }
        let usb = hands.sink.usb();
        if told_usb != Some(usb) {
            told_usb = Some(usb);
            if !tell(&l.socket, &FromInput::Usb(usb)) {
                link = None;
                continue;
            }
        }
        let locks = hands.sink.locks();
        if told_locks != Some(locks) {
            told_locks = Some(locks);
            if !tell(&l.socket, &FromInput::Locks(locks)) {
                link = None;
                continue;
            }
        }
        // A board that is gone is no reason to let go of the keyboard.
        let supply = hands.supply.as_mut().and_then(|s| s.state().ok().flatten());
        if told_supply != Some(supply) {
            told_supply = Some(supply);
            if !tell(&l.socket, &FromInput::Supply(supply)) {
                link = None;
            }
        }
    }
}

/// How often to look what is in the drive. The computer can eject it too.
const EJECTED: Duration = Duration::from_secs(1);

/// The drive role. An image stays in the drive when this role or the web role ends, because the computer may be in the middle of an
/// installation.
fn use_drive(control: &OwnedFd, drive: &mut dyn VirtualDrive) -> io::Result<()> {
    let mut link: Option<OwnedFd> = None;
    let mut told = None;
    let mut problem = None;
    let timeout = Timespec {
        tv_sec: EJECTED.as_secs() as i64,
        tv_nsec: 0,
    };
    loop {
        let mut fds = vec![PollFd::new(control, PollFlags::IN)];
        fds.extend(link.as_ref().map(|l| PollFd::new(l, PollFlags::IN)));
        match poll(&mut fds, link.is_some().then_some(&timeout)) {
            Err(rustix::io::Errno::INTR) => continue,
            r => r?,
        };
        let ready: Vec<bool> = fds.iter().map(|f| !f.revents().is_empty()).collect();
        if ready.get(1) == Some(&true)
            && let Some(l) = &link
        {
            match media::receive(l) {
                Ok(Some((m, file))) => {
                    problem = change(drive, m, file);
                    // An answer also when nothing changed.
                    told = None;
                }
                Ok(None) => link = None,
                Err(e) => {
                    gluur_core::log!("drive: refused a message: {e}");
                    link = None;
                }
            }
        }
        if ready[0] {
            match handoff::receive_in_role(control)? {
                None => return Ok(()),
                Some(ToRole::Drive(fd)) => (link, told, problem) = (Some(fd), None, None),
                Some(_) => {}
            }
        }
        let Some(l) = &link else { continue };
        let inserted = drive.inserted()?;
        if inserted.is_none() {
            // Meanwhile it was ejected on the computer.
            problem = problem.filter(|p| *p != Problem::Locked);
        }
        let state = DriveState {
            inserted,
            problem,
            cd_limit: drive.cd_limit(),
            can_force: drive.can_force(),
        };
        if told.as_ref() != Some(&state) {
            if media::send_state(l, &state).is_err() {
                link = None;
            }
            told = Some(state);
        }
    }
}

/// Does what the web role asks for, and says what is wrong if that cannot be done.
fn change(
    drive: &mut dyn VirtualDrive,
    message: ToDrive,
    file: Option<OwnedFd>,
) -> Option<Problem> {
    let force = message == ToDrive::Eject { force: true };
    let out = if force && drive.can_force() {
        gluur_core::log!("drive: takes the image out, also when the computer has locked the drive");
        drive.force()
    } else {
        drive.eject()
    };
    let result = out.and_then(|()| {
        let (ToDrive::Insert { image, cd }, Some(file)) = (message, file) else {
            return Ok(None);
        };
        let size = media::check_file(&file)?;
        if cd && !(media::CD_LEAST..drive.cd_limit()).contains(&size) {
            return Ok(Some(Problem::CdSize));
        }
        drive.insert(&image, cd, File::from(file), size)?;
        Ok(None)
    });
    result.unwrap_or_else(|e| {
        gluur_core::log!("drive: {e}");
        let locked = e.kind() == io::ErrorKind::ResourceBusy;
        Some(if locked {
            Problem::Locked
        } else {
            Problem::Image
        })
    })
}

/// Sends without waiting: a web role that does not read must not hold up this role while a button is down.
fn tell(to: &UnixStream, message: &FromInput) -> bool {
    let mut out = Vec::new();
    link::encode(message, &mut out);
    let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
    rustix::net::send(to, &out, flags) == Ok(out.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_web_role_that_does_not_read_holds_nothing_up() {
        let (ours, _theirs) = UnixStream::pair().unwrap();
        let start = Instant::now();
        let sent = (0..1_000_000).find(|_| !tell(&ours, &FromInput::Power(None)));
        assert!(sent.is_some_and(|n| n > 10), "{sent:?}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
