//! Between the process that starts the roles and each role: one packet per message, sometimes with a socket attached.
//!
//! The starting process connects the roles with each other. So no socket has a name in the file system that another program could
//! open, and a role that was restarted gets new connections. When this link closes, the role must end.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use crate::card;
use crate::clock;
use crate::hostname::Hostname;
use crate::screen::Place;
use crate::sizes::{Next, Size};
use crate::ssh;
use crate::system::{self, Change, RootHash};
use crate::usb_drive;
use crate::usb_speed::{self, Speed};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
};

const MAX: usize = 128;
/// With all keys for SSH, both files for the clock, and three names of the device.
const LONG: usize = ssh::FILE_MAX + 2 * clock::FILE_MAX + 3 * Place::NAME_MAX + MAX;

/// To a role.
#[derive(Debug)]
pub enum ToRole {
    /// The other end is the video role, or for the video role the web role.
    Video(OwnedFd),
    /// The other end is the input role, or for the input role the web role.
    Input(OwnedFd),
    /// The other end is the drive role, or for the drive role the web role, for the messages in [`crate::media`].
    Drive(OwnedFd),
    /// For the update role: an update comes from here. For the web role: send it there.
    Update(OwnedFd),
    /// The other end is the net role, or for the net role the web role, for the messages in [`crate::net`].
    Net(OwnedFd),
    /// For the input role, before anything else: the lines of the power buttons, if the starting process has them.
    Buttons(Option<OwnedFd>),
    /// The other end is the role of the tiny screen, or for that one the web role, for the messages in [`crate::screen`].
    Screen(OwnedFd),
    /// For the role of the tiny screen: where the device can be found now.
    Place(Place),
    /// For the web role: whether the video hardware does not answer, so that only a restart of the device helps.
    VideoStuck(bool),
    /// For the update role: the place for the kernel, and then in another message the one for the rest of the system.
    Part(OwnedFd),
    /// For the role that looks for updates, and for the web role: the way from one to the other.
    Look(OwnedFd),
    /// For the update role: 0 when it was done, or the number of the reason why not.
    Answer(u8),
    /// For the web role: SSH, the password of `root`, the clock and the name now.
    System(Box<system::State>),
    /// For the role that looks for updates and for the one that installs them, before the link: what exactly it has to do.
    Task(String),
    /// For the web role: how fast our USB device is.
    UsbSpeed(usb_speed::State),
    /// For the web role: the update that a person wants comes from here.
    Fetch(OwnedFd),
    /// For the role that gets a certificate from the owner's ACME server, and for the web role: the way from one to the other.
    Acme(OwnedFd),
    /// For the web role: it is stored that this version and this system stay, so nothing is on trial any more.
    Kept,
}

/// From the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromWeb {
    /// Start the update role and connect it with us. With a text it takes only that version.
    Update(Option<String>),
    /// Somebody uses this version, so it stays.
    Keep,
    /// Go back to the version before.
    Back,
    /// Go back to the system before. The device restarts.
    BackSystem,
    /// Start the role that looks for updates.
    Look,
    /// Get the file of this version, such as `system 1.2.0`.
    Fetch(String),
    /// Give our USB device another speed.
    UsbSpeed(Speed),
    /// Change something in the system.
    System(Change),
    /// Start the role that talks to the ACME server.
    Acme,
}

/// Two connected sockets for this link.
pub fn pair() -> io::Result<(OwnedFd, OwnedFd)> {
    Ok(rustix::net::socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

/// Two connected sockets for the messages in [`crate::link`].
pub fn stream_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    let (a, b) = std::os::unix::net::UnixStream::pair()?;
    Ok((a.into(), b.into()))
}

/// Never waits: a role that does not read must not stop the starting process too. Then the message is lost.
pub fn send_to_role(to: impl AsFd, message: ToRole) -> io::Result<()> {
    let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
    let (kind, fd) = match &message {
        ToRole::Video(fd) => (1, fd),
        ToRole::Input(fd) => (2, fd),
        ToRole::Drive(fd) => (3, fd),
        ToRole::Update(fd) => (4, fd),
        ToRole::Net(fd) => (6, fd),
        ToRole::Buttons(Some(fd)) => (7, fd),
        ToRole::Screen(fd) => (8, fd),
        ToRole::Place(p) => {
            let ip = p.address.map_or([0; 4], |a| a.octets());
            let known = u8::from(p.address.is_some());
            let mut data = vec![9, known, p.v6.into()];
            data.extend(ip);
            data.extend(p.name.as_bytes());
            rustix::net::send(to, &data, flags)?;
            return Ok(());
        }
        ToRole::Part(fd) => (10, fd),
        ToRole::Look(fd) => (12, fd),
        ToRole::Fetch(fd) => (15, fd),
        ToRole::Acme(fd) => (17, fd),
        ToRole::Task(text) => {
            rustix::net::send(to, &[&[14], text.as_bytes()].concat(), flags)?;
            return Ok(());
        }
        ToRole::Answer(why) => {
            rustix::net::send(to, &[11, *why], flags)?;
            return Ok(());
        }
        ToRole::System(state) => {
            rustix::net::send(to, &[&[13], &state.encode()[..]].concat(), flags)?;
            return Ok(());
        }
        ToRole::UsbSpeed(state) => {
            rustix::net::send(to, &[&[16], &state.encode()[..]].concat(), flags)?;
            return Ok(());
        }
        ToRole::Buttons(None) => {
            rustix::net::send(to, &[7], flags)?;
            return Ok(());
        }
        ToRole::Kept => {
            rustix::net::send(to, &[18], flags)?;
            return Ok(());
        }
        ToRole::VideoStuck(is) => {
            rustix::net::send(to, &[5, u8::from(*is)], flags)?;
            return Ok(());
        }
    };
    let fds = [fd.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = SendAncillaryBuffer::new(&mut space);
    if !extra.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(io::Error::other("no room for a socket"));
    }
    rustix::net::sendmsg(to, &[IoSlice::new(&[kind])], &mut extra, flags)?;
    Ok(())
}

/// The next message for a role. `None` means that the role must end.
pub fn receive_in_role(from: impl AsFd) -> io::Result<Option<ToRole>> {
    let mut data = vec![0; LONG];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = RecvAncillaryBuffer::new(&mut space);
    let got = rustix::net::recvmsg(
        from,
        &mut [IoSliceMut::new(&mut data)],
        &mut extra,
        RecvFlags::CMSG_CLOEXEC,
    );
    // The starting process is gone, and there was something from us that it had not read.
    if matches!(got, Err(rustix::io::Errno::CONNRESET)) {
        return Ok(None);
    }
    let got = got?;
    if got.bytes == 0 {
        return Ok(None);
    }
    let fd = extra.drain().find_map(|m| match m {
        RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
        _ => None,
    });
    let bad = |what| Err(io::Error::new(io::ErrorKind::InvalidData, what));
    let fits = match data[0] {
        5 | 11 => got.bytes == 2,
        16 => got.bytes == 6,
        9 => (7..=7 + Place::NAME_MAX).contains(&got.bytes),
        13 | 14 => got.bytes > 1,
        _ => got.bytes == 1,
    };
    if !fits
        || got
            .flags
            .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
    {
        return bad("bad message");
    }
    match (data[0], fd) {
        (5, None) if data[1] < 2 => Ok(Some(ToRole::VideoStuck(data[1] == 1))),
        (1, Some(fd)) => Ok(Some(ToRole::Video(fd))),
        (2, Some(fd)) => Ok(Some(ToRole::Input(fd))),
        (3, Some(fd)) => Ok(Some(ToRole::Drive(fd))),
        (4, Some(fd)) => Ok(Some(ToRole::Update(fd))),
        (6, Some(fd)) => Ok(Some(ToRole::Net(fd))),
        (7, fd) => Ok(Some(ToRole::Buttons(fd))),
        (8, Some(fd)) => Ok(Some(ToRole::Screen(fd))),
        (10, Some(fd)) => Ok(Some(ToRole::Part(fd))),
        (12, Some(fd)) => Ok(Some(ToRole::Look(fd))),
        (15, Some(fd)) => Ok(Some(ToRole::Fetch(fd))),
        (17, Some(fd)) => Ok(Some(ToRole::Acme(fd))),
        (18, None) => Ok(Some(ToRole::Kept)),
        (14, None) => match std::str::from_utf8(&data[1..got.bytes]) {
            Ok(text) => Ok(Some(ToRole::Task(text.to_owned()))),
            Err(_) => bad("bad task"),
        },
        (11, None) => Ok(Some(ToRole::Answer(data[1]))),
        (13, None) => match system::State::decode(&data[1..got.bytes]) {
            Some(state) => Ok(Some(ToRole::System(Box::new(state)))),
            None => bad("bad state of the system"),
        },
        (16, None) => match usb_speed::State::decode(&data[1..got.bytes]) {
            Some(state) => Ok(Some(ToRole::UsbSpeed(state))),
            None => bad("bad speed of the USB device"),
        },
        (9, None) => {
            let name = std::str::from_utf8(&data[7..got.bytes]).unwrap_or("\n");
            if !Place::is_name(name) || data[1] > 1 || data[2] > 1 {
                return bad("bad place");
            }
            let ip = [data[3], data[4], data[5], data[6]];
            Ok(Some(ToRole::Place(Place {
                name: name.to_owned(),
                address: (data[1] == 1).then(|| ip.into()),
                v6: data[2] == 1,
            })))
        }
        _ => bad("unknown message or no socket"),
    }
}

pub fn send_from_web(to: impl AsFd, message: &FromWeb) -> io::Result<()> {
    let mut data = Vec::with_capacity(MAX);
    match message {
        FromWeb::Update(only) => {
            data.push(3);
            data.extend(only.as_deref().unwrap_or_default().as_bytes());
        }
        FromWeb::Keep => data.push(4),
        FromWeb::Back => data.push(5),
        FromWeb::BackSystem => data.push(6),
        FromWeb::Look => data.push(7),
        FromWeb::Acme => data.push(23),
        FromWeb::Fetch(what) => {
            data.push(15);
            data.extend(what.as_bytes());
        }
        FromWeb::UsbSpeed(speed) => {
            data.push(21);
            data.extend(speed.name().as_bytes());
        }
        FromWeb::System(Change::SshOn) => data.push(8),
        FromWeb::System(Change::SshOff) => data.push(9),
        FromWeb::System(Change::Root(hash)) => {
            data.push(10);
            data.extend(hash.text().as_bytes());
        }
        FromWeb::System(Change::Locked) => data.push(11),
        FromWeb::System(Change::Add(keys)) => {
            data.push(12);
            data.extend(ssh::lines(keys).as_bytes());
        }
        FromWeb::System(Change::Remove(key)) => {
            data.push(13);
            data.extend(key.line().as_bytes());
        }
        FromWeb::System(Change::Clock(settings)) => {
            data.extend([14, u8::from(settings.dhcp)]);
            data.extend(settings.text().as_bytes());
        }
        FromWeb::System(Change::Now(seconds)) => {
            data.push(18);
            data.extend(seconds.to_le_bytes());
        }
        FromWeb::System(Change::DriveMinutes(minutes)) => data.extend([19, *minutes]),
        FromWeb::System(Change::DriveOpen) => data.push(20),
        FromWeb::System(Change::Card(wish)) => {
            data.push(16);
            data.extend(wish.text().as_bytes());
        }
        FromWeb::System(Change::Name(name)) => {
            data.push(17);
            data.extend(name.as_ref().map_or("", |n| n.name()).as_bytes());
        }
        FromWeb::System(Change::Reset { images }) => data.extend([22, u8::from(*images)]),
    }
    rustix::net::send(to, &data, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// From the video role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FromVideoRole {
    /// Whether its driver does not answer.
    Stuck(bool),
    /// End me and start me again like this.
    Again(Next),
}

pub fn send_from_video(to: impl AsFd, message: FromVideoRole) -> io::Result<()> {
    let mut data = Vec::new();
    match message {
        FromVideoRole::Stuck(is) => data.push(u8::from(is)),
        FromVideoRole::Again(Next { size, tried }) => {
            data.push(2);
            data.extend(size.width.to_le_bytes());
            data.extend(size.height.to_le_bytes());
            data.extend(tried.to_le_bytes());
        }
    }
    rustix::net::send(to, &data, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// `None` means that the video role ended.
pub fn receive_from_video(from: impl AsFd) -> io::Result<Option<FromVideoRole>> {
    let mut data = [0; MAX];
    let (_, n) = rustix::net::recv(from, &mut data, RecvFlags::TRUNC)?;
    if n == 0 {
        return Ok(None);
    }
    let bad = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "bad message from the video role",
        )
    };
    match *data.get(..n).ok_or_else(bad)? {
        [stuck @ 0..=1] => Ok(Some(FromVideoRole::Stuck(stuck == 1))),
        [2, a, b, c, d, t0, t1, t2, t3] => {
            let (width, height) = (u16::from_le_bytes([a, b]), u16::from_le_bytes([c, d]));
            // The new role reads it as an option.
            let size: Size = Size { width, height }
                .to_string()
                .parse()
                .map_err(|_| bad())?;
            let tried = u32::from_le_bytes([t0, t1, t2, t3]);
            Ok(Some(FromVideoRole::Again(Next { size, tried })))
        }
        _ => Err(bad()),
    }
}

fn short(text: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(text).ok()?;
    ((1..MAX).contains(&text.len())).then(|| text.to_owned())
}

/// The next message from the web role. `None` means that it ended.
pub fn receive_from_web(from: impl AsFd) -> io::Result<Option<FromWeb>> {
    let mut data = vec![0; LONG];
    // With TRUNC the result is the real length, also when it did not fit.
    let (_, n) = rustix::net::recv(from, &mut data, RecvFlags::TRUNC)?;
    if n == 0 {
        return Ok(None);
    }
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad message from the web role");
    let data = data.get(..n).ok_or_else(bad)?;
    match data {
        [3] => Ok(Some(FromWeb::Update(None))),
        [3, only @ ..] => Ok(Some(FromWeb::Update(Some(short(only).ok_or_else(bad)?)))),
        [15, what @ ..] => Ok(Some(FromWeb::Fetch(short(what).ok_or_else(bad)?))),
        [4] => Ok(Some(FromWeb::Keep)),
        [5] => Ok(Some(FromWeb::Back)),
        [6] => Ok(Some(FromWeb::BackSystem)),
        [7] => Ok(Some(FromWeb::Look)),
        [23] => Ok(Some(FromWeb::Acme)),
        [8] => Ok(Some(FromWeb::System(Change::SshOn))),
        [9] => Ok(Some(FromWeb::System(Change::SshOff))),
        [10, hash @ ..] => {
            let hash = std::str::from_utf8(hash).ok().and_then(RootHash::read);
            let hash = hash.ok_or_else(bad)?;
            Ok(Some(FromWeb::System(Change::Root(hash))))
        }
        [11] => Ok(Some(FromWeb::System(Change::Locked))),
        // The web role has checked them, but it is not the one that decides what comes into the file.
        [12, keys @ ..] => {
            let keys = std::str::from_utf8(keys).ok().map(ssh::read_new);
            match keys {
                Some(Ok(keys)) if !keys.is_empty() => Ok(Some(FromWeb::System(Change::Add(keys)))),
                _ => Err(bad()),
            }
        }
        [13, key @ ..] => {
            let keys = std::str::from_utf8(key).ok().map(ssh::read_stored);
            match keys {
                Some(Ok(mut keys)) if keys.len() == 1 => {
                    Ok(Some(FromWeb::System(Change::Remove(keys.remove(0)))))
                }
                _ => Err(bad()),
            }
        }
        [14, dhcp @ 0..=1, settings @ ..] => {
            let settings = std::str::from_utf8(settings).ok();
            let mut settings = settings.and_then(clock::Settings::read).ok_or_else(bad)?;
            settings.dhcp = *dhcp == 1;
            Ok(Some(FromWeb::System(Change::Clock(settings))))
        }
        [16, wish @ ..] => {
            let wish = std::str::from_utf8(wish).ok().and_then(card::Wish::read);
            Ok(Some(FromWeb::System(Change::Card(wish.ok_or_else(bad)?))))
        }
        [18, seconds @ ..] => {
            let seconds = seconds.try_into().map_err(|_| bad())?;
            let now = Change::Now(u64::from_le_bytes(seconds));
            Ok(Some(FromWeb::System(now)))
        }
        [19, m] if usb_drive::MINUTES.contains(m) => {
            Ok(Some(FromWeb::System(Change::DriveMinutes(*m))))
        }
        [20] => Ok(Some(FromWeb::System(Change::DriveOpen))),
        [21, speed @ ..] => {
            let speed = std::str::from_utf8(speed).ok().and_then(Speed::from_name);
            Ok(Some(FromWeb::UsbSpeed(speed.ok_or_else(bad)?)))
        }
        [17] => Ok(Some(FromWeb::System(Change::Name(None)))),
        [17, name @ ..] => {
            let name = std::str::from_utf8(name).ok().and_then(Hostname::new);
            let name = name.ok_or_else(bad)?;
            Ok(Some(FromWeb::System(Change::Name(Some(name)))))
        }
        [22, images @ 0..=1] => Ok(Some(FromWeb::System(Change::Reset {
            images: *images == 1,
        }))),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostname::Naming;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    #[test]
    fn a_socket_arrives_and_works() {
        let (starter, role) = pair().unwrap();
        let (a, b) = stream_pair().unwrap();
        send_to_role(&starter, ToRole::Input(b)).unwrap();
        let Some(ToRole::Input(b)) = receive_in_role(&role).unwrap() else {
            panic!("wrong message");
        };
        UnixStream::from(a).write_all(b"hi").unwrap();
        let mut got = String::new();
        UnixStream::from(b).read_to_string(&mut got).unwrap();
        assert_eq!(got, "hi");
        drop(starter);
        assert!(receive_in_role(&role).unwrap().is_none());
    }

    #[test]
    fn the_buttons_come_with_or_without_lines() {
        let (starter, role) = pair().unwrap();
        let (a, _b) = stream_pair().unwrap();
        for lines in [None, Some(a)] {
            let there = lines.is_some();
            send_to_role(&starter, ToRole::Buttons(lines)).unwrap();
            let got = receive_in_role(&role).unwrap();
            assert!(matches!(got, Some(ToRole::Buttons(l)) if l.is_some() == there));
        }
    }

    #[test]
    fn the_way_to_the_acme_role_arrives() {
        let (starter, role) = pair().unwrap();
        let (a, _b) = stream_pair().unwrap();
        send_to_role(&starter, ToRole::Acme(a)).unwrap();
        let got = receive_in_role(&role).unwrap();
        assert!(matches!(got, Some(ToRole::Acme(_))));
        rustix::net::send(&starter, &[17], SendFlags::empty()).unwrap();
        assert!(receive_in_role(&role).is_err());
    }

    #[test]
    fn the_places_for_a_system_come_one_by_one_or_not_at_all() {
        let (starter, role) = pair().unwrap();
        let (a, _b) = stream_pair().unwrap();
        send_to_role(&starter, ToRole::Part(a)).unwrap();
        send_to_role(&starter, ToRole::Answer(9)).unwrap();
        let got = receive_in_role(&role).unwrap();
        assert!(matches!(got, Some(ToRole::Part(_))));
        let got = receive_in_role(&role).unwrap();
        assert!(matches!(got, Some(ToRole::Answer(9))));
        for bad in [&[10][..], &[11], &[11, 1, 1]] {
            rustix::net::send(&starter, bad, SendFlags::empty()).unwrap();
            assert!(receive_in_role(&role).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_place_arrives_as_it_is() {
        let (starter, role) = pair().unwrap();
        let place = Place {
            name: "gluur.local".into(),
            address: Some([192, 0, 2, 7].into()),
            v6: false,
        };
        let empty = Place {
            v6: true,
            ..Place::default()
        };
        let long = Place {
            name: "x".repeat(Place::NAME_MAX),
            ..place.clone()
        };
        for p in [place, empty, long] {
            send_to_role(&starter, ToRole::Place(p.clone())).unwrap();
            let got = receive_in_role(&role).unwrap();
            assert!(matches!(got, Some(ToRole::Place(q)) if q == p));
        }
        for bad in [
            &[9][..],
            &[9, 2, 0, 1, 1, 1, 1],
            &[9, 1, 0, 1, 1, 1, 1, b'\n'],
            &[9, 1, 0, 1, 1, 1, 1, 0xff],
        ] {
            rustix::net::send(&starter, bad, SendFlags::empty()).unwrap();
            assert!(receive_in_role(&role).is_err(), "{bad:?}");
        }
        // Nobody reads, and still nobody waits.
        while send_to_role(&starter, ToRole::Place(Place::default())).is_ok() {}
    }

    #[test]
    fn the_state_of_the_system_arrives_as_it_is() {
        let (starter, role) = pair().unwrap();
        let mark = system::Mark::new(b"0123456789abcde/");
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me";
        let keys = ssh::read_new(key).unwrap();
        let servers = ["a", "b", "c", "d"].map(str::to_owned);
        for n in 0..64u8 {
            let state = system::State {
                done: 250 + n % 6,
                ssh: n & 1 != 0,
                damaged: n & 2 != 0,
                works: n & 4 != 0,
                root: mark.filter(|_| n & 8 != 0),
                built_in: n & 16 != 0,
                keys: if n & 32 != 0 { keys.clone() } else { vec![] },
                clock: {
                    let automatic = n & 1 != 0;
                    let servers = &servers[..usize::from(n) % 5];
                    let mut clock = clock::Settings::new(automatic, servers).unwrap();
                    clock.dhcp = n & 2 != 0;
                    clock
                },
                drive: (n & 32 != 0).then_some([0, 1, 5, 15, 60][usize::from(n % 5)]),
                time: clock::Status::read("state synced\nchecked 5\nserver a\n")
                    .filter(|_| n & 2 != 0),
                card: card::Status::read("on=card\ncard=used\nid=0123456789\nunseen=3\n")
                    .filter(|_| n & 4 != 0),
                naming: Naming {
                    chosen: Hostname::new("kvm-1").filter(|_| n & 4 != 0),
                    default: Hostname::new("gluur-1a2b").filter(|_| n & 8 != 0),
                    used: ["", "kvm-2.local"][usize::from(n & 1)].into(),
                },
                can_reset: n & 1 != 0,
                resets: n & 2 != 0,
                unfinished: n & 4 != 0,
            };
            send_to_role(&starter, ToRole::System(Box::new(state.clone()))).unwrap();
            let got = receive_in_role(&role).unwrap();
            assert!(matches!(got, Some(ToRole::System(s)) if *s == state));
        }
        for bad in [
            &[13][..],
            &[13, 0],
            &[13, 0, 128],
            &[13, 0, 0, b'a'],
            &[13, 0, 16, b'a'],
            &[[13, 0, 16].as_slice(), &[b'!'; 16]].concat(),
            &[[13, 0, 16].as_slice(), &[b'a'; 17]].concat(),
        ] {
            rustix::net::send(&starter, bad, SendFlags::empty()).unwrap();
            assert!(receive_in_role(&role).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn that_a_trial_is_over_arrives() {
        let (starter, role) = pair().unwrap();
        send_to_role(&starter, ToRole::Kept).unwrap();
        assert!(matches!(receive_in_role(&role), Ok(Some(ToRole::Kept))));
        rustix::net::send(&starter, &[18, 1], SendFlags::empty()).unwrap();
        assert!(receive_in_role(&role).is_err());
    }

    #[test]
    fn the_speed_of_the_usb_device_arrives_as_it_is() {
        let (starter, role) = pair().unwrap();
        for n in 0..8u8 {
            for chosen in Speed::ALL {
                for now in [None, Some(12), Some(480), Some(5000), Some(10_000)] {
                    let state = usb_speed::State {
                        done: 250 + n % 6,
                        possible: n & 1 != 0,
                        automatic: n & 2 != 0,
                        works: n & 4 != 0,
                        chosen,
                        now,
                    };
                    send_to_role(&starter, ToRole::UsbSpeed(state)).unwrap();
                    let got = receive_in_role(&role).unwrap();
                    assert!(matches!(got, Some(ToRole::UsbSpeed(s)) if s == state));
                }
            }
        }
        for bad in [
            &[16][..],
            &[16, 0, 0, 0, 0],
            &[16, 0, 8, 0, 0, 0],
            &[16, 0, 0, 3, 0, 0],
            &[16, 0, 0, 0, 1, 0],
            &[16, 0, 0, 0, 0, 0, 0],
        ] {
            rustix::net::send(&starter, bad, SendFlags::empty()).unwrap();
            assert!(receive_in_role(&role).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_known_messages_arrive() {
        let (starter, web) = pair().unwrap();
        let key =
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f me";
        let key = ssh::read_new(key).unwrap().remove(0);
        let hash = format!("$6$rounds=100000${}${}", "s".repeat(16), "h".repeat(86));
        for m in [
            FromWeb::Update(None),
            FromWeb::Update(Some("system 1.2.0".into())),
            FromWeb::Fetch("server 1.2.0-rc.1".into()),
            FromWeb::Keep,
            FromWeb::Back,
            FromWeb::BackSystem,
            FromWeb::Look,
            FromWeb::Acme,
            FromWeb::UsbSpeed(Speed::Automatic),
            FromWeb::UsbSpeed(Speed::Fast),
            FromWeb::UsbSpeed(Speed::Compatible),
            FromWeb::System(Change::SshOn),
            FromWeb::System(Change::SshOff),
            FromWeb::System(Change::Locked),
            FromWeb::System(Change::Root(RootHash::read(&hash).unwrap())),
            FromWeb::System(Change::Add(vec![key.clone(), key.clone()])),
            FromWeb::System(Change::Remove(key.clone())),
            FromWeb::System(Change::Clock(clock::Settings::default())),
            FromWeb::System(Change::Clock({
                let mut off = clock::Settings::default();
                off.dhcp = false;
                off
            })),
            FromWeb::System(Change::Now(1_800_000_000)),
            FromWeb::System(Change::DriveMinutes(15)),
            FromWeb::System(Change::DriveOpen),
            FromWeb::System(Change::Card(card::Wish::Restart)),
            FromWeb::System(Change::Card(card::Wish::Erase(
                card::Id::read("0123456789").unwrap(),
            ))),
            FromWeb::System(Change::Name(None)),
            FromWeb::System(Change::Name(Hostname::new("kvm-1"))),
            FromWeb::System(Change::Reset { images: false }),
            FromWeb::System(Change::Reset { images: true }),
        ] {
            send_from_web(&web, &m).unwrap();
            assert_eq!(receive_from_web(&starter).unwrap(), Some(m));
        }
        let line = key.line();
        let command = format!("\x0ccommand=\"x\" {line}");
        let both = format!("\x0d{line}\n{line}");
        let long = [b"\x0a", hash.as_bytes(), b"x"].concat();
        let old = [b"\x0a", hash.replace("$6$", "$1$").as_bytes()].concat();
        let two = [b"\x0a", hash.as_bytes(), b"\n"].concat();
        for bad in [
            &b"\x01"[..],
            b"\x02",
            b"\x0c",
            b"\x0d",
            b"\x0e",
            command.as_bytes(),
            both.as_bytes(),
            b"\x03\xff",
            b"\x0f",
            b"\x0f\xff",
            b"\x10",
            b"\x10erase all\n",
            b"\x11-a",
            b"\x11a\n",
            b"\x11\xff",
            b"\x15",
            b"\x15slow",
            b"\x15fast\n",
            b"\x08x",
            b"\x09\n",
            b"\x0a",
            b"\x0a!",
            b"\x0b!",
            &long,
            &old,
            &two,
            &[1; 200],
        ] {
            rustix::net::send(&web, bad, SendFlags::empty()).unwrap();
            assert!(receive_from_web(&starter).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_role_ends_in_order_when_nobody_read_its_message() {
        let (starter, role) = pair().unwrap();
        send_from_video(&role, FromVideoRole::Stuck(true)).unwrap();
        drop(starter);
        assert!(receive_in_role(&role).unwrap().is_none());
    }

    #[test]
    fn the_video_role_can_ask_for_a_new_start() {
        let (starter, role) = pair().unwrap();
        let next = Next {
            size: Size::new(1280, 720),
            tried: 0x8000_0003,
        };
        for m in [
            FromVideoRole::Stuck(true),
            FromVideoRole::Stuck(false),
            FromVideoRole::Again(next),
        ] {
            send_from_video(&role, m).unwrap();
            assert_eq!(receive_from_video(&starter).unwrap(), Some(m));
        }
        let wild = Next {
            size: Size::new(1281, 9000),
            tried: 0,
        };
        send_from_video(&role, FromVideoRole::Again(wild)).unwrap();
        assert!(receive_from_video(&starter).is_err());
        for bad in [&[3][..], &[2, 0, 5], &[1; 200]] {
            rustix::net::send(&role, bad, SendFlags::empty()).unwrap();
            assert!(receive_from_video(&starter).is_err(), "{bad:?}");
        }
        drop(role);
        assert_eq!(receive_from_video(&starter).unwrap(), None);
    }

    #[test]
    fn a_message_without_its_socket_is_refused() {
        let (starter, role) = pair().unwrap();
        rustix::net::send(&starter, &[1], SendFlags::empty()).unwrap();
        assert!(receive_in_role(&role).is_err());
    }
}
