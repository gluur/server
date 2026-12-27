//! Between the process that starts the roles and each role: one packet per message, sometimes with a socket attached.
//!
//! The starting process connects the roles with each other. So no socket has a name in the file system that another program could
//! open, and a role that was restarted gets new connections. When this link closes, the role must end.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use crate::screen::Place;
use crate::sizes::{Next, Size};
use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
};

const MAX: usize = 128;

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
}

/// From the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromWeb {
    /// Start the update role and connect it with us.
    Update,
    /// Somebody uses this version, so it stays.
    Keep,
    /// Go back to the version before.
    Back,
    /// Go back to the system before. The device restarts.
    BackSystem,
    /// Start the role that looks for updates.
    Look,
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

pub fn send_to_role(to: impl AsFd, message: ToRole) -> io::Result<()> {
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
            // A display that hangs must not stop us too. Then the message is lost, and the caller tries again.
            let flags = SendFlags::NOSIGNAL | SendFlags::DONTWAIT;
            rustix::net::send(to, &data, flags)?;
            return Ok(());
        }
        ToRole::Part(fd) => (10, fd),
        ToRole::Look(fd) => (12, fd),
        ToRole::Answer(why) => {
            rustix::net::send(to, &[11, *why], SendFlags::NOSIGNAL)?;
            return Ok(());
        }
        ToRole::Buttons(None) => {
            rustix::net::send(to, &[7], SendFlags::NOSIGNAL)?;
            return Ok(());
        }
        ToRole::VideoStuck(is) => {
            rustix::net::send(to, &[5, u8::from(*is)], SendFlags::NOSIGNAL)?;
            return Ok(());
        }
    };
    let fds = [fd.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut extra = SendAncillaryBuffer::new(&mut space);
    if !extra.push(SendAncillaryMessage::ScmRights(&fds)) {
        return Err(io::Error::other("no room for a socket"));
    }
    rustix::net::sendmsg(
        to,
        &[IoSlice::new(&[kind])],
        &mut extra,
        SendFlags::NOSIGNAL,
    )?;
    Ok(())
}

/// The next message for a role. `None` means that the role must end.
pub fn receive_in_role(from: impl AsFd) -> io::Result<Option<ToRole>> {
    let mut data = [0; MAX];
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
        9 => (7..=7 + Place::NAME_MAX).contains(&got.bytes),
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
        (11, None) => Ok(Some(ToRole::Answer(data[1]))),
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
        FromWeb::Update => data.push(3),
        FromWeb::Keep => data.push(4),
        FromWeb::Back => data.push(5),
        FromWeb::BackSystem => data.push(6),
        FromWeb::Look => data.push(7),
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

/// The next message from the web role. `None` means that it ended.
pub fn receive_from_web(from: impl AsFd) -> io::Result<Option<FromWeb>> {
    let mut data = [0; MAX];
    // With TRUNC the result is the real length, also when it did not fit.
    let (_, n) = rustix::net::recv(from, &mut data, RecvFlags::TRUNC)?;
    if n == 0 {
        return Ok(None);
    }
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "bad message from the web role");
    let data = data.get(..n).ok_or_else(bad)?;
    match data {
        [3] => Ok(Some(FromWeb::Update)),
        [4] => Ok(Some(FromWeb::Keep)),
        [5] => Ok(Some(FromWeb::Back)),
        [6] => Ok(Some(FromWeb::BackSystem)),
        [7] => Ok(Some(FromWeb::Look)),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn only_known_messages_arrive() {
        let (starter, web) = pair().unwrap();
        for m in [
            FromWeb::Update,
            FromWeb::Keep,
            FromWeb::Back,
            FromWeb::BackSystem,
            FromWeb::Look,
        ] {
            send_from_web(&web, &m).unwrap();
            assert_eq!(receive_from_web(&starter).unwrap(), Some(m));
        }
        for bad in [&b"\x01"[..], b"\x02", b"\x08", b"\x03x", &[1; 200]] {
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
