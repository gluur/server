//! Reads the public list of updates, and gets one update when a person wants it. It can do nothing else: HTTPS with the usual certificates, to
//! three places.
//!
//! | What | Where |
//! |---|---|
//! | the list | always the same name and path |
//! | where the file of a version is | always the same name, and a path that we make from a version and the name of a file |
//! | the file | the place that the answer before this one names, if it is one where GitHub keeps files |
//!
//! The requests have no version of this device, no number of it, and not even the name of this program. Each one needs one connection, and ends
//! after one answer. Nothing that comes from a site can lead to another connection of the same process.

pub mod dns;

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{CertificateError, ClientConfig, ClientConnection, RootCertStore};

/// The site with the list.
pub const LIST: &str = "gluur.github.io";
/// The site that knows where the files are.
pub const FILES: &str = "github.com";
/// The files themselves are at a name directly below this one. Which one it is can change.
const STORES: &str = ".githubusercontent.com";
/// The largest list.
const SIZE: usize = 65536;
/// The most of an answer that comes before the list or the file. That of GitHub has almost 6 KB.
const HEAD: usize = 16384;
/// The longest path. That of GitHub has about 1 KB, with a signature that counts for an hour.
const PATH: usize = 4096;
/// For one step on the network.
const STEP: Duration = Duration::from_secs(10);
/// While a file comes. The one who stores it may be busy, and then GitHub has to wait for us too.
const PATIENT: Duration = Duration::from_secs(30);
/// For a whole answer without a file.
const ALL: Duration = Duration::from_secs(30);

/// What went wrong, for the person who waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// There is no way to the internet.
    Network,
    /// Nobody knows the site, or its address cannot be right.
    Name,
    /// The certificate does not count at this time. The clock of the device is probably wrong.
    Clock,
    /// This is not the site, or it says something that we do not understand.
    Site,
    /// There is no such file.
    Gone,
    /// The file has another size than the list says.
    Size,
    /// The connection ended too early.
    Cut,
}

impl Trouble {
    pub fn word(self) -> &'static str {
        match self {
            Trouble::Network => "network",
            Trouble::Name => "name",
            Trouble::Clock => "clock",
            Trouble::Site => "site",
            Trouble::Gone => "gone",
            Trouble::Size => "size",
            Trouble::Cut => "cut",
        }
    }
}

#[derive(Debug)]
pub struct Problem {
    pub trouble: Trouble,
    text: String,
}

impl Problem {
    pub fn new(trouble: Trouble, text: impl fmt::Display) -> Self {
        let text = text.to_string();
        Problem { trouble, text }
    }

    /// On a connection that was open.
    fn on_the_way(e: io::Error) -> Self {
        use CertificateError as C;
        let tls = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>());
        let trouble = match tls {
            Some(rustls::Error::InvalidCertificate(
                C::Expired
                | C::ExpiredContext { .. }
                | C::NotValidYet
                | C::NotValidYetContext { .. },
            )) => Trouble::Clock,
            Some(_) => Trouble::Site,
            None => Trouble::Cut,
        };
        Problem::new(trouble, e)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

fn strange() -> Problem {
    Problem::new(Trouble::Site, "a strange answer")
}

/// Where a file is, as GitHub says it. There is none that is not at GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    host: String,
    path: String,
}

impl Place {
    /// From an address such as `https://release-assets.githubusercontent.com/x?y`.
    pub fn from_address(address: &str) -> Option<Self> {
        let rest = address.strip_prefix("https://")?;
        let (host, path) = rest.split_at(rest.find('/')?);
        Place::new(host, path)
    }

    /// Both are checked. No other port, user or site can be hidden in the name, and nothing can follow the path in the request.
    pub fn new(host: &str, path: &str) -> Option<Self> {
        let first = host.strip_suffix(STORES)?;
        let is_name = (1..=63).contains(&first.len())
            && !first.starts_with('-')
            && first
                .bytes()
                .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        let is_path = path.starts_with('/')
            && path.len() <= PATH
            && path.bytes().all(|c| (0x21..0x7f).contains(&c) && c != b'#');
        (is_name && is_path).then(|| Place {
            host: host.to_owned(),
            path: path.to_owned(),
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn path(&self) -> &str {
        &self.path
    }
}

fn request(host: &str, path: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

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
    /// This one address of the own network counts too.
    local: Option<IpAddr>,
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
        // It is marked because it has no post-quantum key exchange. See notes/tls.md. Nothing here is secret: everybody can get the same
        // list and the same files, and what is installed has a signature.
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
            local: instead.map(|i| i.resolver.ip()),
        })
    }

    /// Finds this site and opens a connection to it. Nothing after this needs another one.
    pub fn connect(&self, host: &str) -> Result<TcpStream, Problem> {
        let nobody = || Problem::new(Trouble::Network, "no name server answers");
        let all = dns::find(host, &self.resolvers).ok_or_else(nobody)?;
        let text = format!("there is no address on the internet for {host}");
        let mut problem = Problem::new(Trouble::Name, text);
        let counts = |ip: &IpAddr| self.local == Some(*ip) || is_outside(*ip);
        for ip in all.into_iter().filter(counts) {
            let done = TcpStream::connect_timeout(&(ip, self.port).into(), STEP).and_then(|s| {
                s.set_read_timeout(Some(STEP))?;
                s.set_write_timeout(Some(STEP))?;
                Ok(s)
            });
            match done {
                Ok(s) => return Ok(s),
                Err(e) => problem = Problem::new(Trouble::Network, e),
            }
        }
        Err(problem)
    }

    fn send(&self, tcp: TcpStream, host: &str, path: &str) -> Result<Tls, Problem> {
        let site = |e: &dyn fmt::Display| Problem::new(Trouble::Site, e);
        let name = ServerName::try_from(host.to_owned()).map_err(|e| site(&e))?;
        let tls = ClientConnection::new(self.config.clone(), name).map_err(|e| site(&e))?;
        let mut tls = rustls::StreamOwned::new(tls, tcp);
        let sent = tls.write_all(request(host, path).as_bytes());
        sent.map_err(Problem::on_the_way)?;
        Ok(tls)
    }

    /// Asks for the list.
    pub fn list(&self, tcp: TcpStream) -> Result<Vec<u8>, Problem> {
        list(&mut self.send(tcp, LIST, "/updates.json")?)
    }

    /// Asks where the file at this path of [`FILES`] is.
    pub fn place(&self, tcp: TcpStream, path: &str) -> Result<Place, Problem> {
        place(&mut self.send(tcp, FILES, path)?)
    }

    /// Gets a file of this size, piece by piece. `begins` comes before the first one, when nothing but the end of the connection can go
    /// wrong any more.
    pub fn file(
        &self,
        tcp: TcpStream,
        place: &Place,
        size: u64,
        begins: &[u8],
        to: &mut impl Write,
    ) -> Result<(), Problem> {
        let mut from = self.send(tcp, &place.host, &place.path)?;
        let patient = from.sock.set_read_timeout(Some(PATIENT));
        patient.map_err(Problem::on_the_way)?;
        file(&mut from, size, begins, to)
    }
}

type Tls = rustls::StreamOwned<ClientConnection, TcpStream>;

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

/// What an answer says about itself.
#[derive(Debug)]
struct Head {
    status: u16,
    /// Where it leads to.
    location: Option<String>,
    /// How long the rest is.
    length: Option<u64>,
    /// The rest is not simply what we asked for.
    coded: bool,
}

/// Reads an answer up to its content, and what has already come of that.
fn head(from: &mut impl Read, end: Instant) -> Result<(Head, Vec<u8>), Problem> {
    let mut all = Vec::new();
    let mut part = [0; 4096];
    loop {
        if let Some(at) = all.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = all.split_off(at + 4);
            let head = std::str::from_utf8(&all[..at]).ok().and_then(read_head);
            return Ok((head.ok_or_else(strange)?, rest));
        }
        if all.len() > HEAD {
            return Err(strange());
        }
        more(from, end, &mut part, &mut all)?;
    }
}

fn more(
    from: &mut impl Read,
    end: Instant,
    part: &mut [u8],
    all: &mut Vec<u8>,
) -> Result<(), Problem> {
    if Instant::now() >= end {
        return Err(Problem::new(Trouble::Cut, "the answer takes too long"));
    }
    match from.read(part).map_err(Problem::on_the_way)? {
        0 => Err(Problem::new(Trouble::Cut, "the answer was cut off")),
        n => {
            all.extend_from_slice(&part[..n]);
            Ok(())
        }
    }
}

fn read_head(text: &str) -> Option<Head> {
    let mut lines = text.split("\r\n");
    let status = lines.next()?.strip_prefix("HTTP/1.1 ")?;
    let status = status.split_once(' ').map_or(status, |(s, _)| s);
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut head = Head {
        status: status
            .parse()
            .ok()
            .filter(|_| status.len() == 3 && is_number(status))?,
        location: None,
        length: None,
        coded: false,
    };
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                let n = value.parse().ok().filter(|_| is_number(value))?;
                if head.length.replace(n).is_some() {
                    return None;
                }
            }
            "location" => {
                if head.location.replace(value.to_owned()).is_some() {
                    return None;
                }
            }
            "transfer-encoding" | "content-encoding" => head.coded = true,
            _ => {}
        }
    }
    Some(head)
}

/// The list in the answer of the site. There is no way to send us to another place.
fn list(from: &mut impl Read) -> Result<Vec<u8>, Problem> {
    let end = Instant::now() + ALL;
    let (head, mut all) = head(from, end)?;
    if head.status != 200 {
        return Err(Problem::new(Trouble::Gone, "there is no list"));
    }
    let length = head.length.filter(|n| *n <= SIZE as u64 && !head.coded);
    let length = length.ok_or_else(strange)? as usize;
    let mut part = [0; 4096];
    while all.len() < length {
        more(from, end, &mut part, &mut all)?;
    }
    all.truncate(length);
    Ok(all)
}

/// The only answer that may lead to another place. Another process goes there, and only once.
fn place(from: &mut impl Read) -> Result<Place, Problem> {
    let (head, _) = head(from, Instant::now() + ALL)?;
    match (head.status, head.location) {
        (301 | 302 | 303 | 307 | 308, Some(l)) => Place::from_address(&l).ok_or_else(|| {
            Problem::new(Trouble::Site, "the file is at a place that is not allowed")
        }),
        (404 | 410, _) => Err(Problem::new(Trouble::Gone, "there is no such file")),
        _ => Err(strange()),
    }
}

fn file(
    from: &mut impl Read,
    size: u64,
    begins: &[u8],
    to: &mut impl Write,
) -> Result<(), Problem> {
    let (head, first) = head(from, Instant::now() + ALL)?;
    match head.status {
        200 if head.coded => return Err(strange()),
        200 => {}
        404 | 410 => return Err(Problem::new(Trouble::Gone, "there is no such file")),
        _ => return Err(strange()),
    }
    if head.length != Some(size) {
        let text = "the file has another size than the list says";
        return Err(Problem::new(Trouble::Size, text));
    }
    let gone = |e| Problem::new(Trouble::Cut, format!("nobody takes the file: {e}"));
    to.write_all(begins).map_err(gone)?;
    let mut left = size;
    let mut give = |data: &[u8], left: &mut u64| {
        let n = data.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
        *left -= n as u64;
        to.write_all(&data[..n]).map_err(gone)
    };
    give(&first, &mut left)?;
    let mut part = [0; 16384];
    while left > 0 {
        match from.read(&mut part).map_err(Problem::on_the_way)? {
            0 => return Err(Problem::new(Trouble::Cut, "the file was cut off")),
            n => give(&part[..n], &mut left)?,
        }
    }
    Ok(())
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
        let slow = list(&mut Slow(text.as_bytes(), 1));
        let fast = list(&mut Slow(text.as_bytes(), 4096));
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
        let text = request(LIST, "/updates.json");
        let lines: Vec<_> = text.split("\r\n").collect();
        let expected = [
            "GET /updates.json HTTP/1.1",
            "Host: gluur.github.io",
            "Connection: close",
            "",
            "",
        ];
        assert_eq!(lines, expected);
    }

    #[test]
    fn a_file_can_only_be_where_github_keeps_files() {
        let good = "https://release-assets.githubusercontent.com/a/b?c=d%2B&e=f";
        let p = Place::from_address(good).unwrap();
        assert_eq!(p.host(), "release-assets.githubusercontent.com");
        assert_eq!(p.path(), "/a/b?c=d%2B&e=f");
        assert_eq!(Place::new(p.host(), p.path()), Some(p));
        let long = format!("https://x.githubusercontent.com/{}", "a".repeat(PATH));
        for bad in [
            "",
            "/a",
            "http://x.githubusercontent.com/a",
            "HTTPS://x.githubusercontent.com/a",
            "https://x.githubusercontent.com",
            "https://x.githubusercontent.com?a/b",
            "https://githubusercontent.com/a",
            "https://.githubusercontent.com/a",
            "https://-x.githubusercontent.com/a",
            "https://a.b.githubusercontent.com/a",
            "https://xgithubusercontent.com/a",
            "https://github.com/a",
            "https://example.com/a",
            "https://example.com/.githubusercontent.com/a",
            "https://x.githubusercontent.com.example.com/a",
            "https://x.githubusercontent.com./a",
            "https://x.githubusercontent.com:444/a",
            "https://me@x.githubusercontent.com/a",
            "https://example.com#.githubusercontent.com/a",
            "https://192.0.2.1/a",
            "https://X.githubusercontent.com/a",
            "https://x.githubusercontent.com/a b",
            "https://x.githubusercontent.com/a\r\nHost: b",
            "https://x.githubusercontent.com/a#b",
            "https://x.githubusercontent.com/\u{e9}",
            &long,
        ] {
            assert_eq!(Place::from_address(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn only_one_answer_leads_to_another_place() {
        let ask = |text: &str| place(&mut Slow(text.as_bytes(), 7)).map_err(|p| p.trouble);
        let to = "Location: https://x.githubusercontent.com/a\r\n";
        let good = format!("HTTP/1.1 302 Found\r\nA: b\r\n{to}Content-Length: 0\r\n\r\n");
        assert_eq!(ask(&good).unwrap().path(), "/a");
        for (bad, why) in [
            (format!("HTTP/1.1 200 OK\r\n{to}\r\n"), Trouble::Site),
            (format!("HTTP/1.1 302 Found\r\n{to}{to}\r\n"), Trouble::Site),
            ("HTTP/1.1 302 Found\r\n\r\n".into(), Trouble::Site),
            (
                "HTTP/1.1 302 Found\r\nLocation: https://192.0.2.1/\r\n\r\n".into(),
                Trouble::Site,
            ),
            (format!("HTTP/1.1 404 No\r\n{to}\r\n"), Trouble::Gone),
            (format!("HTTP/1.1 302 Found\r\n{to}"), Trouble::Cut),
        ] {
            assert_eq!(ask(&bad), Err(why), "{bad:?}");
        }
    }

    #[test]
    fn a_file_has_exactly_the_size_of_the_list() {
        let get = |head: &str, data: &str, size| {
            let text = format!("HTTP/1.1 {head}\r\n\r\n{data}");
            let mut to = Vec::new();
            let done = file(&mut Slow(text.as_bytes(), 5), size, b"data\n", &mut to);
            let done = done.map_err(|p| p.trouble);
            (done, String::from_utf8(to).unwrap())
        };
        let ok = "200 OK\r\nContent-Length: 6";
        assert_eq!(get(ok, "abcdef", 6), (Ok(()), "data\nabcdef".into()));
        assert_eq!(get(ok, "abcdefgh", 6), (Ok(()), "data\nabcdef".into()));
        let (cut, part) = get(ok, "abcd", 6);
        assert_eq!((cut, part.as_str()), (Err(Trouble::Cut), "data\nabcd"));
        for (head, why) in [
            ("200 OK\r\nContent-Length: 7", Trouble::Size),
            ("200 OK\r\nContent-Length: 5", Trouble::Size),
            ("200 OK", Trouble::Size),
            (
                "200 OK\r\nContent-Length: 6\r\nContent-Encoding: gzip",
                Trouble::Site,
            ),
            ("404 No\r\nContent-Length: 6", Trouble::Gone),
            ("206 Part\r\nContent-Length: 6", Trouble::Site),
            (
                "302 Found\r\nLocation: https://x.githubusercontent.com/a\r\nContent-Length: 6",
                Trouble::Site,
            ),
        ] {
            assert_eq!(get(head, "abcdef", 6), (Err(why), String::new()), "{head}");
        }
    }
}
