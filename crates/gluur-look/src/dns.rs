//! Finds the addresses of a name. The answers are not protected, so they are only a hint: the certificate shows whether it is the right site.
//!
//! RFC 1035, and RFC 3596 for IPv6.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const A: u16 = 1;
const AAAA: u16 = 28;
/// For one answer.
const WAIT: Duration = Duration::from_secs(4);
/// The most resolvers and addresses that we try.
const MOST: usize = 4;

/// The `nameserver` lines of `resolv.conf`.
pub fn resolvers(text: &str) -> Vec<SocketAddr> {
    let all = text.lines().filter_map(|l| {
        let mut words = l.split_whitespace();
        let ip = words
            .next()
            .filter(|w| *w == "nameserver")
            .and(words.next());
        Some(SocketAddr::new(ip?.parse().ok()?, 53))
    });
    all.take(MOST).collect()
}

/// IPv4 first, because more networks have a way out for it. Empty: nobody knows it. `None`: nobody answers.
pub fn find(name: &str, resolvers: &[SocketAddr]) -> Option<Vec<IpAddr>> {
    let mut all: Option<Vec<IpAddr>> = None;
    for kind in [A, AAAA] {
        for r in resolvers {
            if let Ok(found) = ask(name, kind, *r) {
                let all = all.get_or_insert_default();
                if let Some(found) = found {
                    all.extend(found.into_iter().take(MOST));
                    break;
                }
            }
        }
    }
    all
}

/// `None`: this resolver does not know it.
fn ask(name: &str, kind: u16, resolver: SocketAddr) -> io::Result<Option<Vec<IpAddr>>> {
    // The kernel chooses a port that nobody can guess.
    let any: IpAddr = match resolver {
        SocketAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        SocketAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind((any, 0))?;
    socket.connect(resolver)?;
    let mut id = [0; 2];
    rustix::rand::getrandom(&mut id, rustix::rand::GetRandomFlags::empty())?;
    let question = question(id, name, kind);
    socket.send(&question)?;
    let end = Instant::now() + WAIT;
    let mut data = [0; 1500];
    loop {
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        socket.set_read_timeout(Some(left))?;
        let n = socket.recv(&mut data)?;
        // Others may send something too.
        if let Some(found) = answer(&data[..n], &question, kind) {
            return Ok(found);
        }
    }
}

fn question(id: [u8; 2], name: &str, kind: u16) -> Vec<u8> {
    // One question, and the resolver should ask others.
    let mut q = [&id[..], &[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]].concat();
    for part in name.split('.') {
        q.push(part.len() as u8);
        q.extend(part.as_bytes());
    }
    q.push(0);
    q.extend(kind.to_be_bytes());
    q.extend([0, 1]);
    q
}

/// `None`: this is no answer to the question. `Some(None)`: there is no address.
fn answer(data: &[u8], question: &[u8], kind: u16) -> Option<Option<Vec<IpAddr>>> {
    let is_ours = data.len() >= question.len()
        && data[..2] == question[..2]
        && data[2] & 0x80 != 0
        && data[4..6] == [0, 1]
        && data[12..question.len()].eq_ignore_ascii_case(&question[12..]);
    if !is_ours {
        return None;
    }
    if data[3] & 0x0f != 0 {
        return Some(None);
    }
    let count = u16::from_be_bytes([data[6], data[7]]);
    let mut rest = &data[question.len()..];
    let mut found = Vec::new();
    for _ in 0..count {
        let Some((record, next)) = record(rest) else {
            break;
        };
        rest = next;
        // Other names on the way are not checked: whoever could lie there could lie here too.
        match record {
            (k, _) if k != kind => {}
            (A, d) => found.extend(<[u8; 4]>::try_from(d).map(|a| IpAddr::from(Ipv4Addr::from(a)))),
            (_, d) => {
                found.extend(<[u8; 16]>::try_from(d).map(|a| IpAddr::from(Ipv6Addr::from(a))))
            }
        }
    }
    Some(Some(found).filter(|f| !f.is_empty()))
}

type Record<'a> = (u16, &'a [u8]);

/// The kind and the data of the first record, and what comes after it.
fn record(data: &[u8]) -> Option<(Record<'_>, &[u8])> {
    let mut data = data;
    // Its name: parts with their length, until an empty one or a pointer to another place.
    loop {
        let (length, rest) = data.split_first()?;
        data = match length {
            0 => {
                data = rest;
                break;
            }
            0xc0.. => {
                data = rest.get(1..)?;
                break;
            }
            1..=63 => rest.get(usize::from(*length)..)?,
            _ => return None,
        };
    }
    let (head, rest) = data.split_at_checked(10)?;
    let is_internet = head[2..4] == [0, 1];
    let kind = u16::from_be_bytes([head[0], head[1]]);
    let length = u16::from_be_bytes([head[8], head[9]]);
    let (data, rest) = rest.split_at_checked(length.into())?;
    Some(((if is_internet { kind } else { 0 }, data), rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_of(kind: u16, data: &[u8]) -> Vec<u8> {
        let mut r = vec![0xc0, 12];
        r.extend(kind.to_be_bytes());
        r.extend([0, 1, 0, 0, 0, 60]);
        r.extend((data.len() as u16).to_be_bytes());
        r.extend(data);
        r
    }

    fn reply(question: &[u8], records: &[Vec<u8>]) -> Vec<u8> {
        let mut r = question.to_vec();
        (r[2], r[3], r[7]) = (0x81, 0x80, records.len() as u8);
        r.extend(records.concat());
        r
    }

    #[test]
    fn resolvers_come_from_the_file_of_the_system() {
        let text = "# x\nsearch lan\nnameserver 192.0.2.1\n nameserver\t2001:db8::1 \nnameserver nobody\nnameserver\n";
        let all = resolvers(text);
        assert_eq!(
            all,
            [
                "192.0.2.1:53".parse().unwrap(),
                "[2001:db8::1]:53".parse().unwrap()
            ]
        );
        assert!(resolvers("").is_empty());
        assert_eq!(resolvers(&"nameserver 192.0.2.1\n".repeat(9)).len(), MOST);
    }

    #[test]
    fn addresses_are_found_behind_other_names() {
        let q = question([1, 2], "gluur.github.io", A);
        assert_eq!(q[12..], *b"\x05gluur\x06github\x02io\x00\x00\x01\x00\x01");
        let ip = |s: &str| -> IpAddr { s.parse().unwrap() };
        let records = [
            record_of(5, b"\x01x\xc0\x0c"),
            record_of(A, &[192, 0, 2, 7]),
            record_of(A, &[1, 2, 3]),
            record_of(A, &[192, 0, 2, 8]),
        ];
        let r = reply(&q, &records);
        let found = Some(vec![ip("192.0.2.7"), ip("192.0.2.8")]);
        assert_eq!(answer(&r, &q, A), Some(found));
        // Cut anywhere: no panic, and never an address that is not there.
        for n in 0..r.len() {
            if let Some(Some(f)) = answer(&r[..n], &q, A) {
                assert!(
                    f.iter()
                        .all(|i| ["192.0.2.7", "192.0.2.8"].contains(&&*i.to_string()))
                );
            }
        }
        let six = question([1, 2], "gluur.github.io", AAAA);
        let r = reply(&six, &[record_of(AAAA, &[0x20; 16])]);
        assert!(answer(&r, &six, AAAA).unwrap().is_some());
        assert_eq!(answer(&reply(&q, &[]), &q, A), Some(None));
    }

    #[test]
    fn what_is_no_answer_to_our_question_does_not_count() {
        let q = question([1, 2], "gluur.github.io", A);
        let good = reply(&q, &[record_of(A, &[192, 0, 2, 7])]);
        for (at, value) in [
            (0, 9),
            (1, 9),
            (2, 1),
            (5, 2),
            (13, b'x'),
            (q.len() - 3, 28),
        ] {
            let mut bad = good.clone();
            bad[at] = value;
            assert_eq!(answer(&bad, &q, A), None, "byte {at}");
        }
        let mut unknown = good.clone();
        unknown[3] = 0x83;
        assert_eq!(answer(&unknown, &q, A), Some(None));
        // Some resolvers change the letters.
        let mut large = good.clone();
        large[13] = b'G';
        assert!(answer(&large, &q, A).unwrap().is_some());
        // Every byte changed, for panics.
        for i in 0..good.len() {
            for v in [0, 1, 63, 64, 0xc0, 0xff] {
                let mut bad = good.clone();
                bad[i] = v;
                let _ = answer(&bad, &q, A);
            }
        }
    }
}
