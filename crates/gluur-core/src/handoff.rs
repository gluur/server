//! Between the process that starts the roles and each role: one packet per message, sometimes with a socket attached.
//!
//! The starting process connects the roles with each other. So no socket has a name in the file system that another program could
//! open, and a role that was restarted gets new connections. When this link closes, the role must end.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, OwnedFd};

use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketFlags, SocketType,
};

const MAX: usize = 64;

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
    /// For the web role: whether the video hardware does not answer, so that only a restart of the device helps.
    VideoStuck(bool),
    /// For the web role, as its first message: the code for the first setup.
    Code(String),
}

/// From the web role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromWeb {
    /// Show this code to the person at the device. It is needed for the first setup.
    ShowCode(String),
    /// The setup is done.
    HideCode,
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
        ToRole::VideoStuck(is) => {
            rustix::net::send(to, &[5, u8::from(*is)], SendFlags::NOSIGNAL)?;
            return Ok(());
        }
        ToRole::Code(code) => {
            let data = [&[7], code.as_bytes()].concat();
            rustix::net::send(to, &data, SendFlags::NOSIGNAL)?;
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
    let length = match data[0] {
        5 => 2,
        7 => got.bytes,
        _ => 1,
    };
    if got.bytes != length
        || got
            .flags
            .intersects(ReturnFlags::TRUNC | ReturnFlags::CTRUNC)
    {
        return bad("bad message");
    }
    match (data[0], fd) {
        (5, None) if data[1] < 2 => Ok(Some(ToRole::VideoStuck(data[1] == 1))),
        (7, None) => match str::from_utf8(&data[1..got.bytes]) {
            Ok(code) => Ok(Some(ToRole::Code(code.to_owned()))),
            Err(_) => bad("bad code"),
        },
        (1, Some(fd)) => Ok(Some(ToRole::Video(fd))),
        (2, Some(fd)) => Ok(Some(ToRole::Input(fd))),
        (3, Some(fd)) => Ok(Some(ToRole::Drive(fd))),
        (4, Some(fd)) => Ok(Some(ToRole::Update(fd))),
        (6, Some(fd)) => Ok(Some(ToRole::Net(fd))),
        _ => bad("unknown message or no socket"),
    }
}

pub fn send_from_web(to: impl AsFd, message: &FromWeb) -> io::Result<()> {
    let mut data = Vec::with_capacity(MAX);
    match message {
        FromWeb::ShowCode(code) => {
            data.push(1);
            data.extend_from_slice(code.as_bytes());
        }
        FromWeb::HideCode => data.push(2),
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

/// The next message from the web role. `None` means that it ended. The code may only have characters that are safe to print.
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
        [1, code @ ..] if (4..=16).contains(&code.len()) => {
            if !code
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'-')
            {
                return Err(bad());
            }
            Ok(Some(FromWeb::ShowCode(
                String::from_utf8_lossy(code).into_owned(),
            )))
        }
        [2] => Ok(Some(FromWeb::HideCode)),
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
        send_to_role(&starter, ToRole::Code("ABCD-2345".into())).unwrap();
        assert!(
            matches!(receive_in_role(&role).unwrap(), Some(ToRole::Code(c)) if c == "ABCD-2345")
        );
        drop(starter);
        assert!(receive_in_role(&role).unwrap().is_none());
    }

    #[test]
    fn only_clean_codes_are_shown() {
        let (starter, web) = pair().unwrap();
        let plain = [
            FromWeb::HideCode,
            FromWeb::Update,
            FromWeb::Keep,
            FromWeb::Back,
        ];
        for m in plain
            .into_iter()
            .chain([FromWeb::ShowCode("ABCD-2345".into())])
        {
            send_from_web(&web, &m).unwrap();
            assert_eq!(receive_from_web(&starter).unwrap(), Some(m));
        }
        for bad in [&b"\x01AB\x1b[2J"[..], b"\x01", b"\x06", b"\x03x", &[1; 200]] {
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
