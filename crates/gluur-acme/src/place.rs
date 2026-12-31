//! The address of the server, and the names that a certificate can have.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const HOST: usize = 253;
const PATH: usize = 1024;

/// `https://HOST[:PORT]/PATH`, and nothing that could hide another place in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address {
    /// A name in small letters, or an address without brackets.
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Address {
    pub fn read(text: &str) -> Option<Self> {
        let rest = text.strip_prefix("https://")?;
        let (site, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let (host, port) = match site.strip_prefix('[') {
            Some(v6) => {
                let (host, port) = v6.split_once(']')?;
                host.parse::<Ipv6Addr>().ok()?;
                (host, port)
            }
            None => site.split_at(site.find(':').unwrap_or(site.len())),
        };
        let port = match port.strip_prefix(':') {
            None if port.is_empty() => 443,
            Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse().ok().filter(|p| *p != 0)?
            }
            _ => return None,
        };
        let host = host.to_ascii_lowercase();
        let good = path.len() <= PATH
            && path
                .bytes()
                .all(|c| (0x21..0x7f).contains(&c) && c != b'#' && c != b'\\');
        let path = if path.is_empty() { "/" } else { path };
        (good && is_name(&host)).then(|| Address {
            host,
            port,
            path: path.to_owned(),
        })
    }

    /// The path of another address, if that is on the same server.
    pub fn same(&self, other: &str) -> Option<String> {
        let other = Address::read(other)?;
        ((&other.host, other.port) == (&self.host, self.port)).then_some(other.path)
    }

    /// As in the line `Host`.
    pub fn site(&self) -> String {
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        match self.port {
            443 => host,
            p => format!("{host}:{p}"),
        }
    }

    pub fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
}

/// A name in small letters, or an IP address. No name for all computers (`*`): the proof is not possible for that.
pub fn is_name(name: &str) -> bool {
    if name.parse::<IpAddr>().is_ok() {
        return true;
    }
    let letter = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    let part = |p: &str| {
        (1..=63).contains(&p.len())
            && p.bytes().all(letter)
            && !p.starts_with('-')
            && !p.ends_with('-')
    };
    let last = name.rsplit('.').next().unwrap_or_default();
    name.len() <= HOST && name.split('.').all(part) && !last.bytes().all(|b| b.is_ascii_digit())
}

/// The name that the server says when it looks for the proof. For an address it is the one of the reverse search (RFC 8738, 6).
pub fn name_in_hello(name: &str) -> String {
    if let Ok(a) = name.parse::<Ipv4Addr>() {
        let [a, b, c, d] = a.octets();
        return format!("{d}.{c}.{b}.{a}.in-addr.arpa");
    }
    if let Ok(a) = name.parse::<Ipv6Addr>() {
        let bits = a.to_bits();
        let digits = (0..32).map(|i| format!("{:x}.", bits >> (4 * i) & 15));
        return digits.collect::<String>() + "ip6.arpa";
    }
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_hides_no_other_place() {
        let a = Address::read("https://CA.example.org:9000/acme/acme/directory").unwrap();
        assert_eq!((&a.host[..], a.port), ("ca.example.org", 9000));
        assert_eq!(a.site(), "ca.example.org:9000");
        let b = Address::read("https://[fd00::1]").unwrap();
        assert_eq!((b.site().as_str(), &b.path[..]), ("[fd00::1]", "/"));
        assert_eq!(
            Address::read("https://10.0.0.2:443/x").unwrap().site(),
            "10.0.0.2"
        );
        assert_eq!(
            a.same("https://ca.example.org:9000/new?x=1").as_deref(),
            Some("/new?x=1")
        );
        for other in [
            "https://ca.example.org/new",
            "https://ca.example.org:9001/new",
            "http://ca.example.org:9000/new",
            "https://ca.example.org.evil.example:9000/new",
            "https://evil.example/https://ca.example.org:9000/",
            "/new",
            "",
        ] {
            assert_eq!(a.same(other), None, "{other}");
        }
        for bad in [
            "",
            "https://",
            "http://a/",
            "HTTPS://a/",
            "https://a:0/",
            "https://a:+1/",
            "https://a:/",
            "https://a:65536/",
            "https://me@a/",
            "https://a:me@b/",
            "https://a\\b/",
            "https://a#b/",
            "https://a?b/",
            "https://a_b/",
            "https://*.a/",
            "https://a b/",
            "https://[a]/",
            "https://[::1]x/",
            "https://a/b c",
            "https://a/b\r\nX: y",
            "https://a/b#c",
            "https://a/\u{e9}",
            "https://1.2.3/",
            &format!("https://a/{}", "x".repeat(PATH)),
        ] {
            assert_eq!(Address::read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn names_for_a_certificate() {
        for good in [
            "gluur.local",
            "a",
            "x-1.example.org",
            "192.0.2.7",
            "fd00::7",
        ] {
            assert!(is_name(good), "{good}");
        }
        for bad in ["", ".", "a.", "A", "*.a", "-a", "a-", "a b", "1.2.3", "a_b"] {
            assert!(!is_name(bad), "{bad}");
        }
        // The two examples of RFC 8738.
        assert_eq!(name_in_hello("192.0.2.1"), "1.2.0.192.in-addr.arpa");
        assert_eq!(
            name_in_hello("2001:db8::1"),
            "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
        );
        assert_eq!(name_in_hello("gluur.local"), "gluur.local");
    }
}
