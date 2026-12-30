//! Requests over one connection that stays open. The server may close it at any time, and then the work ends: this process cannot open another.

use std::io::{self, Read, Write};
use std::time::Instant;

use crate::place::Address;
use crate::tls::on_the_way;
use crate::{Done, Problem, Why};

/// The most of an answer before its content.
const HEAD: usize = 16 * 1024;
/// The largest content. A chain has some KB.
pub const BODY: usize = 64 * 1024;

/// What the rest of the program needs of an answer.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub location: Option<String>,
    pub nonce: Option<String>,
    /// In seconds. A date there counts as nothing: we wait as long as we want then.
    pub again: Option<u64>,
    pub body: Vec<u8>,
}

/// How the content comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    Is(usize),
    Chunks,
    UntilEnd,
}

pub struct Http<S> {
    stream: S,
    site: String,
    end: Instant,
    /// What came after the last answer. There should be nothing.
    rest: Vec<u8>,
    closed: bool,
}

impl<S: Read + Write> Http<S> {
    pub fn new(stream: S, address: &Address, end: Instant) -> Self {
        Http {
            stream,
            site: address.site(),
            end,
            rest: Vec::new(),
            closed: false,
        }
    }

    /// `content` is signed JSON. Without it this is a GET, or with `head` a HEAD.
    pub fn ask(&mut self, path: &str, head: bool, content: Option<&str>) -> Done<Answer> {
        if self.closed {
            return Err(Problem::new(
                Why::Cut,
                "the server closes the connection after an answer, but the device needs one that stays open",
            ));
        }
        let method = match content {
            Some(_) => "POST",
            None if head => "HEAD",
            None => "GET",
        };
        let mut text = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nUser-Agent: gluur\r\nAccept: */*\r\n",
            self.site
        );
        if let Some(c) = content {
            text += "Content-Type: application/jose+json\r\n";
            text += &format!("Content-Length: {}\r\n", c.len());
        }
        text += "\r\n";
        text += content.unwrap_or_default();
        let sent = self.stream.write_all(text.as_bytes());
        sent.and_then(|()| self.stream.flush())
            .map_err(on_the_way)?;
        self.answer(head)
    }

    fn answer(&mut self, head: bool) -> Done<Answer> {
        loop {
            let at = loop {
                if let Some(at) = self.rest.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at;
                }
                if self.rest.len() > HEAD {
                    return Err(Problem::strange("it is too long"));
                }
                if !self.more()? {
                    return Err(Problem::new(Why::Cut, "the server closed the connection"));
                }
            };
            let rest = self.rest.split_off(at + 4);
            let first = std::mem::replace(&mut self.rest, rest);
            let read = std::str::from_utf8(&first[..at]).ok().and_then(read_head);
            let (mut answer, length, closes) = read.ok_or_else(|| Problem::strange("no HTTP"))?;
            // "Go on" and similar words come before the real answer.
            if (100..200).contains(&answer.status) {
                continue;
            }
            self.closed = closes || length == Length::UntilEnd;
            if head || matches!(answer.status, 204 | 304) {
                self.closed = closes;
                return Ok(answer);
            }
            answer.body = match length {
                Length::Is(n) => self.take(n)?,
                Length::Chunks => self.chunks()?,
                Length::UntilEnd => {
                    while self.more()? {
                        if self.rest.len() > BODY {
                            return Err(Problem::strange("it is too long"));
                        }
                    }
                    std::mem::take(&mut self.rest)
                }
            };
            return Ok(answer);
        }
    }

    /// `false`: there is no more.
    fn more(&mut self) -> Done<bool> {
        if Instant::now() >= self.end {
            return Err(Problem::new(Why::Cut, "it takes too long"));
        }
        let mut part = [0; 4096];
        match self.stream.read(&mut part) {
            Ok(n) => {
                self.rest.extend_from_slice(&part[..n]);
                Ok(n > 0)
            }
            // Without a goodbye of TLS the length of the answer decides.
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(on_the_way(e)),
        }
    }

    fn take(&mut self, n: usize) -> Done<Vec<u8>> {
        if n > BODY {
            return Err(Problem::strange("it is too long"));
        }
        while self.rest.len() < n {
            if !self.more()? {
                return Err(Problem::new(Why::Cut, "the answer was cut off"));
            }
        }
        let rest = self.rest.split_off(n);
        Ok(std::mem::replace(&mut self.rest, rest))
    }

    fn line(&mut self) -> Done<String> {
        loop {
            if let Some(at) = self.rest.windows(2).position(|w| w == b"\r\n") {
                let line = self.take(at + 2)?;
                let line = String::from_utf8(line).ok();
                return line
                    .map(|l| l.trim_end().to_owned())
                    .ok_or_else(|| Problem::strange("a line"));
            }
            if self.rest.len() > HEAD {
                return Err(Problem::strange("a line is too long"));
            }
            if !self.more()? {
                return Err(Problem::new(Why::Cut, "the answer was cut off"));
            }
        }
    }

    /// RFC 9112, 7.1.
    fn chunks(&mut self) -> Done<Vec<u8>> {
        let mut all = Vec::new();
        loop {
            let line = self.line()?;
            let size = line.split(';').next().unwrap_or_default().trim_end();
            let good = (1..=8).contains(&size.len()) && size.bytes().all(|b| b.is_ascii_hexdigit());
            let size = usize::from_str_radix(size, 16).ok().filter(|_| good);
            let size = size.ok_or_else(|| Problem::strange("the size of a part"))?;
            if size == 0 {
                break;
            }
            if size > BODY - all.len() {
                return Err(Problem::strange("it is too long"));
            }
            all.extend(self.take(size)?);
            if self.take(2)? != b"\r\n" {
                return Err(Problem::strange("the end of a part"));
            }
        }
        // More lines of the head can come here. Nobody needs them.
        for _ in 0..100 {
            if self.line()?.is_empty() {
                return Ok(all);
            }
        }
        Err(Problem::strange("it is too long"))
    }
}

fn read_head(text: &str) -> Option<(Answer, Length, bool)> {
    let mut lines = text.split("\r\n");
    let status = lines.next()?.strip_prefix("HTTP/1.1 ")?;
    let status = status.split_once(' ').map_or(status, |(s, _)| s);
    let number = |s: &str| -> Option<u64> {
        let good = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
        s.parse().ok().filter(|_| good)
    };
    let mut answer = Answer {
        status: number(status).filter(|_| status.len() == 3)? as u16,
        ..Answer::default()
    };
    let (mut length, mut chunks, mut closes) = (None, false, false);
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                let n = usize::try_from(number(value)?).ok()?;
                if length.replace(n).is_some_and(|before| before != n) {
                    return None;
                }
            }
            "transfer-encoding" => {
                if chunks || !value.eq_ignore_ascii_case("chunked") {
                    return None;
                }
                chunks = true;
            }
            // We ask for none.
            "content-encoding" if !value.eq_ignore_ascii_case("identity") => return None,
            "connection" => {
                closes |= value
                    .split(',')
                    .any(|v| v.trim().eq_ignore_ascii_case("close"));
            }
            "location" => answer.location = Some(value.to_owned()),
            "replay-nonce" => answer.nonce = Some(value.to_owned()),
            "retry-after" => answer.again = number(value),
            _ => {}
        }
    }
    let length = match (chunks, length) {
        // Two answers to one question: somebody wants to hide something.
        (true, Some(_)) => return None,
        (true, None) => Length::Chunks,
        (false, Some(n)) => Length::Is(n),
        (false, None) => Length::UntilEnd,
    };
    Some((answer, length, closes))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::Duration;

    /// Gives a few bytes at a time, and forgets what it gets.
    pub struct Slow<'a>(pub &'a [u8], pub usize);
    impl Read for Slow<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            let n = to.len().min(self.1);
            self.0.read(&mut to[..n])
        }
    }
    impl Write for Slow<'_> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn http(data: &[u8], step: usize) -> Http<Slow<'_>> {
        let a = Address::read("https://ca/").unwrap();
        Http::new(
            Slow(data, step),
            &a,
            Instant::now() + Duration::from_secs(5),
        )
    }

    fn ask(text: &str) -> Result<Answer, Why> {
        let slow = http(text.as_bytes(), 1).ask("/", false, None);
        let fast = http(text.as_bytes(), 9999).ask("/", false, None);
        assert_eq!(slow.as_ref().ok(), fast.as_ref().ok());
        fast.map_err(|p| p.why)
    }

    #[test]
    fn answers_come_in_three_forms() {
        let head = "HTTP/1.1 201 Created\r\nReplay-Nonce: n\r\nLocation: https://ca/1\r\nRetry-After: 7\r\n";
        for rest in [
            "Content-Length: 5\r\n\r\nhello",
            "Transfer-Encoding: chunked\r\n\r\n2\r\nhe\r\n3;x=y\r\nllo\r\n0\r\nA: b\r\n\r\n",
            "Connection: close\r\n\r\nhello",
        ] {
            let a = ask(&format!("{head}{rest}")).unwrap();
            assert_eq!((a.status, &a.body[..]), (201, &b"hello"[..]), "{rest}");
            assert_eq!((a.nonce.as_deref(), a.again), (Some("n"), Some(7)));
        }
        for bad in [
            "",
            "HTTP/1.1 200 OK\r\n",
            "HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 2000 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nhello",
            "HTTP/1.1 200 OK\r\nContent-Length: +1\r\n\r\nh",
            "HTTP/1.1 200 OK\r\nContent-Length: 65537\r\n\r\nh",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nhe",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nx\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nfffff\r\nh",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffffff\r\nh",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nhello\r\n0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 1\r\n\r\nh",
            "HTTP/1.1 200 OK\r\nnothing\r\nContent-Length: 1\r\n\r\nh",
        ] {
            assert!(ask(bad).is_err(), "{bad:?}");
        }
        let endless = format!("HTTP/1.1 200 OK\r\n{}", "a: b\r\n".repeat(5000));
        assert_eq!(ask(&endless), Err(Why::Site));
        let long = format!("HTTP/1.1 200 OK\r\n\r\n{}", "x".repeat(BODY + 5000));
        assert_eq!(ask(&long), Err(Why::Site));
    }

    #[test]
    fn several_answers_come_over_one_connection() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n";
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 77\r\nReplay-Nonce: z\r\n\r\n";
        let last = "HTTP/1.1 200 OK\r\nConnection: Close\r\nContent-Length: 1\r\n\r\nc";
        let text = format!("{ok}a{head}HTTP/1.1 100 Continue\r\n\r\n{ok}b{last}");
        for step in [1, 7, 9999] {
            let mut h = http(text.as_bytes(), step);
            assert_eq!(h.ask("/", false, None).unwrap().body, b"a");
            let a = h.ask("/", true, None).unwrap();
            assert_eq!((a.nonce.as_deref(), a.body.len()), (Some("z"), 0));
            assert_eq!(h.ask("/", false, Some("{}")).unwrap().body, b"b");
            assert_eq!(h.ask("/", false, None).unwrap().body, b"c");
            assert_eq!(h.ask("/", false, None).unwrap_err().why, Why::Cut);
        }
    }

    /// Not every kind of nonsense, but many: nothing may stop the program or take for ever.
    #[test]
    fn damaged_answers_are_only_refused() {
        let good = "HTTP/1.1 200 OK\r\nReplay-Nonce: n\r\nTransfer-Encoding: chunked\r\nRetry-After: 1\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let mut seed = 1u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for _ in 0..20_000 {
            let mut data = good.as_bytes().to_vec();
            for _ in 0..1 + next() % 4 {
                let at = next() % data.len();
                match next() % 3 {
                    0 => data[at] = next() as u8,
                    1 => drop(data.remove(at)),
                    _ => data.insert(at, b"\r\n:0f ;"[next() % 7]),
                }
            }
            if let Ok(a) = http(&data, 1 + next() % 50).ask("/", false, None) {
                assert!(a.body.len() <= BODY);
            }
        }
    }
}
