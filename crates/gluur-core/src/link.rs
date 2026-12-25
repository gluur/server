//! Messages over a stream socket between two roles: a 4-byte length, then the message.

use std::io::{self, Read, Write};
use std::marker::PhantomData;

use crate::wire::{Bad, Fields};

/// Something that can be sent to another role.
pub trait Message: Sized {
    /// The largest message of this type, in bytes.
    const MAX: usize;

    fn write(&self, out: &mut Vec<u8>);

    /// Checks every field. The whole input must be used.
    fn read(fields: &mut Fields<'_>) -> Result<Self, Bad>;
}

/// Appends a message with its length to `out`.
pub fn encode<M: Message>(message: &M, out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    message.write(out);
    let len = out.len() - start - 4;
    debug_assert!(len <= M::MAX);
    out[start..start + 4].copy_from_slice(&(len as u32).to_le_bytes());
}

/// Collects bytes from a socket and cuts them into messages.
pub struct Inbox<M> {
    buf: Vec<u8>,
    /// Bytes at the front that were already used.
    used: usize,
    kind: PhantomData<fn() -> M>,
}

impl<M> Default for Inbox<M> {
    fn default() -> Self {
        Inbox {
            buf: Vec::new(),
            used: 0,
            kind: PhantomData,
        }
    }
}

impl<M: Message> Inbox<M> {
    /// Where newly received bytes belong: append them here, then call [`Inbox::next`] until it returns `None`.
    pub fn space(&mut self) -> &mut Vec<u8> {
        if self.used > 0 {
            self.buf.drain(..self.used);
            self.used = 0;
        }
        &mut self.buf
    }

    /// The next complete message. After an error the link cannot be used any more, because we lost our place in it.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<M>, Bad> {
        let waiting = &self.buf[self.used..];
        let Some((head, rest)) = waiting.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_le_bytes(*head) as usize;
        if len > M::MAX {
            return Err(Bad::TooBig);
        }
        let Some(body) = rest.get(..len) else {
            return Ok(None);
        };
        let mut fields = Fields(body);
        let message = M::read(&mut fields)?;
        fields.end()?;
        self.used += 4 + len;
        Ok(Some(message))
    }

    /// Reads once from a blocking socket. `false` means that the other side is gone.
    pub fn fill(&mut self, from: &mut impl Read) -> io::Result<bool> {
        let buf = self.space();
        let n = from.take(64 * 1024).read_to_end_once(buf)?;
        Ok(n > 0)
    }
}

trait ReadOnce {
    fn read_to_end_once(self, buf: &mut Vec<u8>) -> io::Result<usize>;
}

impl<R: Read> ReadOnce for io::Take<R> {
    /// One `read` call that appends to `buf`.
    fn read_to_end_once(mut self, buf: &mut Vec<u8>) -> io::Result<usize> {
        let old = buf.len();
        buf.resize(old + self.limit() as usize, 0);
        loop {
            match self.read(&mut buf[old..]) {
                Ok(n) => {
                    buf.truncate(old + n);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    buf.truncate(old);
                    return Err(e);
                }
            }
        }
    }
}

/// Sends one message over a blocking socket.
pub fn send<M: Message>(to: &mut impl Write, message: &M) -> io::Result<()> {
    let mut out = Vec::new();
    encode(message, &mut out);
    to.write_all(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::ToInput;

    #[test]
    fn messages_survive_any_cut() {
        let sent = [
            ToInput::Keyboard {
                modifiers: 1,
                keys: [4, 0, 0, 0, 0, 0],
            },
            ToInput::Release,
            ToInput::Mouse {
                buttons: 1,
                x: 5,
                y: 32767,
                wheel: -1,
            },
        ];
        let mut bytes = Vec::new();
        for m in &sent {
            encode(m, &mut bytes);
        }
        for step in 1..=bytes.len() {
            let mut inbox = Inbox::<ToInput>::default();
            let mut got = Vec::new();
            for part in bytes.chunks(step) {
                inbox.space().extend_from_slice(part);
                while let Some(m) = inbox.next().unwrap() {
                    got.push(m);
                }
            }
            assert_eq!(got, sent, "cut every {step} bytes");
        }
    }

    #[test]
    fn a_huge_length_is_refused_before_it_is_received() {
        let mut inbox = Inbox::<ToInput>::default();
        inbox.space().extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(inbox.next(), Err(Bad::TooBig));
    }

    #[test]
    fn extra_bytes_are_refused() {
        let mut bytes = Vec::new();
        encode(&ToInput::Release, &mut bytes);
        bytes[0] += 1;
        bytes.push(0);
        let mut inbox = Inbox::<ToInput>::default();
        inbox.space().extend_from_slice(&bytes);
        assert_eq!(inbox.next(), Err(Bad::Long));
    }
}
