//! Between the process that starts the roles and each role: one packet per message, sometimes with a socket attached.
//!
//! The starting process connects the roles with each other. So no socket has a name in the file system that another program could
//! open, and a role that was restarted gets new connections. When this link closes, the role must end.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use crate::screen::Place;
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
    )?;
    if got.bytes == 0 {
        return Ok(None);
    }
    let fd = extra.drain().find_map(|m| match m {
        RecvAncillaryMessage::ScmRights(mut fds) => fds.next(),
        _ => None,
    });
    let bad = |what| Err(io::Error::new(io::ErrorKind::InvalidData, what));
    let fits = match data[0] {
        5 => got.bytes == 2,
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
    }
    rustix::net::send(to, &data, SendFlags::NOSIGNAL)?;
    Ok(())
}

/// The video role says whether its driver does not answer.
pub fn send_stuck(to: impl AsFd, stuck: bool) -> io::Result<()> {
    rustix::net::send(to, &[u8::from(stuck)], SendFlags::NOSIGNAL)?;
    Ok(())
}

/// `None` means that the video role ended.
pub fn receive_stuck(from: impl AsFd) -> io::Result<Option<bool>> {
    let mut data = [0; 1];
    let (_, n) = rustix::net::recv(from, &mut data, RecvFlags::TRUNC)?;
    match (n, data[0]) {
        (0, _) => Ok(None),
        (1, stuck @ 0..=1) => Ok(Some(stuck == 1)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad message from the video role",
        )),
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
        for m in [FromWeb::Update, FromWeb::Keep, FromWeb::Back] {
            send_from_web(&web, &m).unwrap();
            assert_eq!(receive_from_web(&starter).unwrap(), Some(m));
        }
        for bad in [&b"\x01"[..], b"\x02", b"\x06", b"\x03x", &[1; 200]] {
            rustix::net::send(&web, bad, SendFlags::empty()).unwrap();
            assert!(receive_from_web(&starter).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_message_without_its_socket_is_refused() {
        let (starter, role) = pair().unwrap();
        rustix::net::send(&starter, &[1], SendFlags::empty()).unwrap();
        assert!(receive_in_role(&role).is_err());
    }
}
