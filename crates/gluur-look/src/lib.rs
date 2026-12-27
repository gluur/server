//! Reads the public list of updates, and can do nothing else: one name, one path, HTTPS with the usual certificates.
//!
//! The request is always the same text. It has no version, name or number of this device, and not even the name of this program. It ends
//! after one answer.

mod dns;

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore};

const HOST: &str = "gluur.github.io";
const REQUEST: &str =
    "GET /updates.json HTTP/1.1\r\nHost: gluur.github.io\r\nConnection: close\r\n\r\n";
/// The largest list.
const SIZE: usize = 65536;
/// The most of the answer that comes before the list.
const HEAD: usize = 8192;
/// For one step on the network.
const STEP: Duration = Duration::from_secs(10);
/// For the whole answer.
const ALL: Duration = Duration::from_secs(30);

/// Other places than the real ones, for tests.
#[derive(Debug, Clone)]
pub struct Instead {
    pub resolver: SocketAddr,
    pub port: u16,
    pub root: Vec<u8>,
}

/// Everything that must be read from files, before this process loses the right to open any.
pub struct Look {
    resolvers: Vec<SocketAddr>,
    port: u16,
    config: Arc<ClientConfig>,
    /// Addresses of this network count too.
    local: bool,
}

impl Look {
    pub fn new(resolvers: &Path, instead: Option<&Instead>) -> io::Result<Self> {
        let mut roots = RootCertStore::empty();
        match instead {
            Some(i) => roots
                .add(CertificateDer::from(i.root.clone()))
                .map_err(io::Error::other)?,
            None => roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned()),
        }
        // It is marked because it has no post-quantum key exchange. See notes/milestone-0.md. Nothing here is secret.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let resolvers = match instead {
            Some(i) => vec![i.resolver],
            None => dns::resolvers(&small_file(resolvers)?),
        };
        Ok(Look {
            resolvers,
            port: instead.map_or(443, |i| i.port),
            config: Arc::new(config),
            local: instead.is_some(),
        })
    }

    /// Finds the site and opens a connection to it. Nothing after this needs another one.
    pub fn connect(&self) -> io::Result<TcpStream> {
        let mut problem = io::Error::other("the name of the site cannot be found");
        let all = dns::find(HOST, &self.resolvers);
        for ip in all.into_iter().filter(|ip| self.local || is_outside(*ip)) {
            match TcpStream::connect_timeout(&(ip, self.port).into(), STEP) {
                Ok(s) => {
                    s.set_read_timeout(Some(STEP))?;
                    s.set_write_timeout(Some(STEP))?;
                    return Ok(s);
                }
                Err(e) => problem = e,
            }
        }
        Err(problem)
    }

    /// Asks for the list.
    pub fn read(&self, mut tcp: TcpStream) -> io::Result<Vec<u8>> {
        let name = ServerName::try_from(HOST).map_err(io::Error::other)?;
        let tls = ClientConnection::new(self.config.clone(), name).map_err(io::Error::other)?;
        let mut tls = tls;
        let mut stream = rustls::Stream::new(&mut tls, &mut tcp);
        stream.write_all(REQUEST.as_bytes())?;
        answer(&mut stream)
    }
}

/// Reads the first 8 KB. Another program may have written this file, and we have all rights here. So it cannot make us wait, and not
/// fill the memory.
pub fn small_file(path: &Path) -> io::Result<String> {
    use rustix::fs::{Mode, OFlags};
    use std::os::fd::AsRawFd;
    // Only to open a device can already do something. So look first at what is there, and then open exactly that.
    let found = rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty())?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&found)?.st_mode);
    if kind != rustix::fs::FileType::RegularFile {
        return Err(io::Error::other("this is not a file"));
    }
    let again = format!("/proc/self/fd/{}", found.as_raw_fd());
    let flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let file = std::fs::File::from(rustix::fs::open(again, flags, Mode::empty())?);
    let mut text = Vec::new();
    file.take(8192).read_to_end(&mut text)?;
    Ok(String::from_utf8_lossy(&text).into_owned())
}

/// The site is on the internet. A resolver that says something else must not make us knock at a device of the owner's network.
fn is_outside(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [first, second, ..] = a.octets();
            !(a.is_private()
                || a.is_loopback()
                || a.is_link_local()
                || a.is_broadcast()
                || first == 0
                || first >= 224
                || (first == 100 && second & 0xc0 == 64))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            // For networks without IPv4: such an address has one of IPv4 in it.
            if s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                return is_outside(Ipv4Addr::from_bits(a.to_bits() as u32).into());
            }
            // Everything that is given out for the internet begins with these three bits. The two exceptions are old tunnels.
            s[0] & 0xe000 == 0x2000 && s[0] != 0x2002 && s[..2] != [0x2001, 0]
        }
    }
}

/// The list in the answer of the server. There is no way to send us to another place.
fn answer(from: &mut impl Read) -> io::Result<Vec<u8>> {
    let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, what.to_owned());
    let end = Instant::now() + ALL;
    let mut all = Vec::new();
    let mut part = [0; 4096];
    let mut wanted = None;
    loop {
        if wanted.is_none() {
            wanted = head(&all).map_err(bad)?;
            if wanted.is_none() && all.len() > HEAD {
                return Err(bad("a strange answer"));
            }
        }
        if let Some((start, length)) = wanted
            && all.len() >= start + length
        {
            return Ok(all[start..start + length].to_vec());
        }
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match from.read(&mut part)? {
            0 => return Err(bad("the answer was cut off")),
            n => all.extend_from_slice(&part[..n]),
        }
    }
}

/// Where the list begins and how long it is, as soon as that is there.
fn head(all: &[u8]) -> Result<Option<(usize, usize)>, &'static str> {
    let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&all[..end]).map_err(|_| "a strange answer")?;
    let mut lines = text.split("\r\n");
    let status = lines.next().unwrap_or_default();
    if status != "HTTP/1.1 200" && !status.starts_with("HTTP/1.1 200 ") {
        return Err("there is no list");
    }
    let mut length = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("a strange answer")?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            let digits = value.bytes().all(|b| b.is_ascii_digit());
            let n: Option<usize> = value.parse().ok().filter(|_| digits && length.is_none());
            length = Some(n.ok_or("a strange answer")?);
        }
        let coded = ["transfer-encoding", "content-encoding"];
        if coded.iter().any(|c| name.eq_ignore_ascii_case(c)) {
            return Err("a strange answer");
        }
    }
    match length {
        Some(n) if n <= SIZE => Ok(Some((end + 4, n))),
        Some(_) => Err("the list is too long"),
        None => Err("a strange answer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives a few bytes at a time.
    struct Slow<'a>(&'a [u8], usize);
    impl Read for Slow<'_> {
        fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
            let n = to.len().min(self.1);
            self.0.read(&mut to[..n])
        }
    }

    fn ask(text: &str) -> Result<String, String> {
        let slow = answer(&mut Slow(text.as_bytes(), 1));
        let fast = answer(&mut Slow(text.as_bytes(), 4096));
        assert_eq!(slow.as_ref().ok(), fast.as_ref().ok());
        let text = fast.map_err(|e| e.to_string())?;
        Ok(String::from_utf8(text).unwrap())
    }

    #[test]
    fn only_a_plain_answer_with_a_length_counts() {
        let ok = "HTTP/1.1 200 OK\r\nServer: x\r\ncontent-length: 3\r\n\r\n";
        assert_eq!(ask(&format!("{ok}abc")), Ok("abc".into()));
        // What comes after it is never read.
        assert_eq!(ask(&format!("{ok}abcdef")), Ok("abc".into()));
        assert_eq!(
            ask("HTTP/1.1 200\r\nContent-Length:0\r\n\r\n"),
            Ok("".into())
        );
        let long = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {SIZE}\r\n\r\n{}",
            "x".repeat(SIZE)
        );
        assert_eq!(ask(&long).unwrap().len(), SIZE);
        for bad in [
            "",
            "HTTP/1.1 200 OK\r\n",
            &format!("{ok}ab"),
            "HTTP/1.1 200 OK\r\n\r\nabc",
            "HTTP/1.1 301 Moved\r\nLocation: https://example.com/\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.1 2000 OK\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.0 200 OK\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: 65537\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: 99999999999999999999999\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: +3\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: -3\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: \r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nContent-Length: 2\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 3\r\n\r\nabc",
            "HTTP/1.1 200 OK\r\nnothing\r\nContent-Length: 3\r\n\r\nabc",
        ] {
            assert!(ask(bad).is_err(), "{bad:?}");
        }
        let endless = format!("HTTP/1.1 200 OK\r\n{}", "a: b\r\n".repeat(5000));
        assert!(ask(&endless).is_err());
    }

    #[test]
    fn a_strange_list_of_resolvers_does_not_stop_us() {
        let dir = std::env::temp_dir().join(format!("gluur-resolv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pipe = dir.join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        for bad in [&pipe, Path::new("/dev/zero"), &dir, &dir.join("none")] {
            assert!(small_file(bad).is_err(), "{bad:?}");
        }
        std::fs::write(dir.join("large"), vec![b'#'; 100_000]).unwrap();
        assert_eq!(small_file(&dir.join("large")).unwrap().len(), 8192);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_resolver_cannot_send_us_into_the_own_network() {
        for (ip, outside) in [
            ("185.199.108.153", true),
            ("2606:50c0:8000::153", true),
            ("64:ff9b::b9c7:6c99", true),
            ("127.0.0.1", false),
            ("0.0.0.0", false),
            ("10.0.0.1", false),
            ("172.16.0.1", false),
            ("192.168.1.1", false),
            ("169.254.1.1", false),
            ("100.64.0.1", false),
            ("224.0.0.1", false),
            ("255.255.255.255", false),
            ("::1", false),
            ("64:ff9b::192.168.1.1", false),
            ("2002:c0a8:101::1", false),
            ("2001::1", false),
            ("::", false),
            ("fe80::1", false),
            ("fd00::1", false),
            ("ff02::1", false),
            ("::ffff:192.168.1.1", false),
        ] {
            assert_eq!(is_outside(ip.parse().unwrap()), outside, "{ip}");
        }
    }

    #[test]
    fn the_request_says_nothing_about_us() {
        let lines: Vec<_> = REQUEST.split("\r\n").collect();
        let expected = [
            "GET /updates.json HTTP/1.1",
            "Host: gluur.github.io",
            "Connection: close",
            "",
            "",
        ];
        assert_eq!(lines, expected);
    }
}
