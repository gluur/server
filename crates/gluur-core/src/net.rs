//! The network of the device itself: what the owner can set, and what the net role says about it.
//!
//! The web role only hands on what the owner wants. The net role reads these messages, and reading them checks every field, so that a web role
//! that was taken over cannot smuggle anything into the files and commands of the system.

use std::net::Ipv4Addr;

use crate::link::Message;
use crate::wire::{Bad, Fields};

pub const DNS_MAX: usize = 3;
/// The most networks in one list.
pub const FOUND_MAX: usize = 40;
const LINKS_MAX: usize = 8;
const ADDRESSES_MAX: usize = 8;

/// How the device gets its IPv4 address. IPv6 always works by itself, if the network has it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Address {
    /// From the router.
    #[default]
    Auto,
    Fixed {
        address: Ipv4Addr,
        prefix: u8,
        router: Option<Ipv4Addr>,
        dns: Vec<Ipv4Addr>,
    },
}

impl Address {
    /// Whether a device can work with this.
    pub fn is_possible(&self) -> bool {
        let Address::Fixed {
            address,
            prefix,
            router,
            dns,
        } = self
        else {
            return true;
        };
        if !(1..=30).contains(prefix) || !is_host(*address) || dns.len() > DNS_MAX {
            return false;
        }
        let mask = u32::MAX << (32 - prefix);
        let is_inside = |a: Ipv4Addr| {
            let rest = a.to_bits() & !mask;
            // The first and the last address of a network belong to nobody.
            a.to_bits() & mask == address.to_bits() & mask && rest != 0 && rest != !mask
        };
        is_inside(*address)
            && router.is_none_or(|r| r != *address && is_inside(r))
            && dns.iter().all(|d| is_host(*d))
    }
}

/// Whether one device can have this address.
pub fn is_host(a: Ipv4Addr) -> bool {
    !(a.octets()[0] == 0 || a.is_loopback() || a.is_multicast() || a.octets()[0] >= 240)
}

/// The password of a wireless network.
#[derive(Clone, PartialEq, Eq)]
pub enum Secret {
    /// The network is open.
    None,
    /// The one that the device has already for the network with this name.
    Same,
    New(String),
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Secret::None => "None",
            Secret::Same => "Same",
            Secret::New(_) => "New(...)",
        })
    }
}

/// 8 to 63 printable characters of ASCII. IEEE 802.11 has no other passphrases.
pub fn is_passphrase(s: &str) -> bool {
    (8..=63).contains(&s.len()) && s.bytes().all(|b| (32..127).contains(&b))
}

/// Names of networks can have any bytes. We take only text without control characters, which is all that a person can type.
pub fn is_network_name(s: &str) -> bool {
    (1..=32).contains(&s.len()) && !s.chars().any(char::is_control)
}

/// Two capital letters, ISO 3166-1. A radio may use other channels in each country.
pub fn is_country(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_uppercase())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wireless {
    pub network: String,
    pub secret: Secret,
    /// The network does not say its name, so the device must ask for it.
    pub hidden: bool,
    pub address: Address,
}

/// All that the owner can set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Settings {
    pub wired: Address,
    /// `None`: the radio is not used.
    pub wireless: Option<Wireless>,
}

impl Settings {
    pub fn is_possible(&self) -> bool {
        self.wired.is_possible()
            && self.wireless.as_ref().is_none_or(|w| {
                is_network_name(&w.network)
                    && w.address.is_possible()
                    && !matches!(&w.secret, Secret::New(s) if !is_passphrase(s))
            })
    }
}

/// From the web role. Each one gets exactly one answer, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToNet {
    /// Answer: `State`.
    Look,
    /// Answer: `Found` or `Refused`.
    Scan,
    /// Use these for a while. Answer: `State` or `Refused`.
    Try(Settings),
    /// Somebody reached the device with the new settings, so they stay. Answer: `State` or `Refused`.
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// These settings cannot work.
    Settings,
    /// There is no radio, or it does not work.
    Radio,
    /// New settings are on trial already, or `Keep` came when there are none.
    Now,
    /// They could not be stored.
    Storage,
}

impl Refused {
    const ALL: [Refused; 4] = [
        Refused::Settings,
        Refused::Radio,
        Refused::Now,
        Refused::Storage,
    ];
}

/// One network connection of the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub wireless: bool,
    /// The cable or the radio is connected.
    pub connected: bool,
    pub hardware: [u8; 6],
    /// Both kinds, as text.
    pub addresses: Vec<String>,
    /// The wireless network, and how strong it is in dBm.
    pub network: Option<(String, i8)>,
}

/// What happens with new settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    /// The settings are stored.
    #[default]
    Stored,
    /// They come into use in a moment, so that the answer still reaches the browser.
    Soon,
    /// They are in use, and the old ones come back after so many seconds.
    Trial(u16),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct State {
    pub phase: Phase,
    /// The last new settings did not work, so the ones before are back.
    pub came_back: bool,
    pub links: Vec<Link>,
    /// The ones in use, or soon in use. Passwords are never in here: `Same` means that there is one.
    pub settings: Settings,
}

/// A wireless network in reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Station {
    pub network: String,
    /// In dBm.
    pub strength: i8,
    pub open: bool,
    /// Its kind of protection is one that we cannot use, such as the one with a user name.
    pub usable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromNet {
    State(State),
    Found(Vec<Station>),
    Refused(Refused),
}

fn put_text(out: &mut Vec<u8>, s: &str) {
    let s = &s.as_bytes()[..s.len().min(255)];
    out.push(s.len() as u8);
    out.extend_from_slice(s);
}

fn text(f: &mut Fields<'_>) -> Result<String, Bad> {
    let n = f.u8()?.into();
    let s = std::str::from_utf8(f.take(n)?).map_err(|_| Bad::Value("text"))?;
    if s.chars().any(char::is_control) {
        return Err(Bad::Value("text"));
    }
    Ok(s.into())
}

fn ip(f: &mut Fields<'_>) -> Result<Ipv4Addr, Bad> {
    Ok(Ipv4Addr::new(f.u8()?, f.u8()?, f.u8()?, f.u8()?))
}

/// A list, with its length in one byte.
fn put_list<T>(out: &mut Vec<u8>, list: &[T], most: usize, put: impl Fn(&mut Vec<u8>, &T)) {
    let list = &list[..list.len().min(most)];
    out.push(list.len() as u8);
    for t in list {
        put(out, t);
    }
}

fn list<T>(
    f: &mut Fields<'_>,
    most: usize,
    read: impl Fn(&mut Fields<'_>) -> Result<T, Bad>,
) -> Result<Vec<T>, Bad> {
    let n = usize::from(f.u8()?);
    if n > most {
        return Err(Bad::Value("length of a list"));
    }
    (0..n).map(|_| read(f)).collect()
}

impl Address {
    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Address::Auto => out.push(0),
            Address::Fixed {
                address,
                prefix,
                router,
                dns,
            } => {
                out.push(1);
                out.extend_from_slice(&address.octets());
                out.push(*prefix);
                let router = router.as_slice();
                put_list(out, router, 1, |o, a| o.extend_from_slice(&a.octets()));
                put_list(out, dns, DNS_MAX, |o, a| o.extend_from_slice(&a.octets()));
            }
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        if !f.flag()? {
            return Ok(Address::Auto);
        }
        Ok(Address::Fixed {
            address: ip(f)?,
            prefix: f.u8()?,
            router: list(f, 1, ip)?.pop(),
            dns: list(f, DNS_MAX, ip)?,
        })
    }
}

impl Settings {
    fn write(&self, out: &mut Vec<u8>) {
        self.wired.write(out);
        out.push(self.wireless.is_some().into());
        let Some(w) = &self.wireless else { return };
        put_text(out, &w.network);
        match &w.secret {
            Secret::None => out.push(0),
            Secret::Same => out.push(1),
            Secret::New(s) => {
                out.push(2);
                put_text(out, s);
            }
        }
        out.push(w.hidden.into());
        w.address.write(out);
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        let wired = Address::read(f)?;
        let wireless = if f.flag()? {
            Some(Wireless {
                network: text(f)?,
                secret: match f.u8()? {
                    0 => Secret::None,
                    1 => Secret::Same,
                    2 => Secret::New(text(f)?),
                    _ => return Err(Bad::Value("secret")),
                },
                hidden: f.flag()?,
                address: Address::read(f)?,
            })
        } else {
            None
        };
        Ok(Settings { wired, wireless })
    }
}

impl Message for ToNet {
    const MAX: usize = 512;

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            ToNet::Look => out.push(1),
            ToNet::Scan => out.push(2),
            ToNet::Try(s) => {
                out.push(3);
                s.write(out);
            }
            ToNet::Keep => out.push(4),
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        Ok(match f.u8()? {
            1 => ToNet::Look,
            2 => ToNet::Scan,
            // Whether they are possible is for the net role to say: it answers, and the link goes on.
            3 => ToNet::Try(Settings::read(f)?),
            4 => ToNet::Keep,
            k => return Err(Bad::Kind(k)),
        })
    }
}

impl Message for FromNet {
    const MAX: usize = 8192;

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            FromNet::State(s) => {
                out.push(1);
                let (phase, seconds) = match s.phase {
                    Phase::Stored => (0, 0),
                    Phase::Soon => (1, 0),
                    Phase::Trial(n) => (2, n),
                };
                out.push(phase);
                out.extend_from_slice(&seconds.to_le_bytes());
                out.push(s.came_back.into());
                put_list(out, &s.links, LINKS_MAX, |o, l| {
                    o.extend_from_slice(&[l.wireless.into(), l.connected.into()]);
                    o.extend_from_slice(&l.hardware);
                    put_list(o, &l.addresses, ADDRESSES_MAX, |o, a| put_text(o, a));
                    put_list(o, l.network.as_slice(), 1, |o, (name, strength)| {
                        put_text(o, name);
                        o.extend_from_slice(&strength.to_le_bytes());
                    });
                });
                s.settings.write(out);
            }
            FromNet::Found(all) => {
                out.push(2);
                put_list(out, all, FOUND_MAX, |o, s| {
                    put_text(o, &s.network);
                    o.extend_from_slice(&s.strength.to_le_bytes());
                    o.extend_from_slice(&[s.open.into(), s.usable.into()]);
                });
            }
            FromNet::Refused(r) => out.extend_from_slice(&[3, *r as u8]),
        }
    }

    fn read(f: &mut Fields<'_>) -> Result<Self, Bad> {
        Ok(match f.u8()? {
            1 => {
                let phase = match (f.u8()?, f.u16()?) {
                    (0, 0) => Phase::Stored,
                    (1, 0) => Phase::Soon,
                    (2, n) => Phase::Trial(n),
                    _ => return Err(Bad::Value("phase")),
                };
                FromNet::State(State {
                    phase,
                    came_back: f.flag()?,
                    links: list(f, LINKS_MAX, |f| {
                        let (wireless, connected) = (f.flag()?, f.flag()?);
                        let mut hardware = [0; 6];
                        hardware.copy_from_slice(f.take(6)?);
                        Ok(Link {
                            wireless,
                            connected,
                            hardware,
                            addresses: list(f, ADDRESSES_MAX, text)?,
                            network: list(f, 1, |f| Ok((text(f)?, f.i8()?)))?.pop(),
                        })
                    })?,
                    settings: Settings::read(f)?,
                })
            }
            2 => FromNet::Found(list(f, FOUND_MAX, |f| {
                Ok(Station {
                    network: text(f)?,
                    strength: f.i8()?,
                    open: f.flag()?,
                    usable: f.flag()?,
                })
            })?),
            3 => {
                let r = Refused::ALL.get(usize::from(f.u8()?));
                FromNet::Refused(*r.ok_or(Bad::Value("reason"))?)
            }
            k => return Err(Bad::Kind(k)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Inbox, encode};
    use std::fmt::Debug;

    fn fixed(address: &str, prefix: u8, router: &str, dns: &[&str]) -> Address {
        Address::Fixed {
            address: address.parse().unwrap(),
            prefix,
            router: router.parse().ok(),
            dns: dns.iter().map(|d| d.parse().unwrap()).collect(),
        }
    }

    fn full() -> Settings {
        Settings {
            wired: fixed("192.168.1.5", 24, "192.168.1.1", &["9.9.9.9", "1.1.1.1"]),
            wireless: Some(Wireless {
                network: "Caf\u{e9} \"1\"".into(),
                secret: Secret::New("correct horse".into()),
                hidden: true,
                address: Address::Auto,
            }),
        }
    }

    fn survives<M: Message + Debug + PartialEq>(m: M) {
        let mut inbox = Inbox::<M>::default();
        encode(&m, inbox.space());
        assert_eq!(inbox.next().unwrap(), Some(m));
    }

    #[test]
    fn messages_survive() {
        for m in [
            ToNet::Look,
            ToNet::Scan,
            ToNet::Try(full()),
            ToNet::Try(Settings::default()),
            ToNet::Keep,
        ] {
            survives(m);
        }
        let link = Link {
            wireless: true,
            connected: true,
            hardware: [1, 2, 3, 4, 5, 6],
            addresses: vec!["10.0.0.5/24".into(), "fe80::1/64".into()],
            network: Some(("Home".into(), -61)),
        };
        for phase in [Phase::Stored, Phase::Soon, Phase::Trial(119)] {
            survives(FromNet::State(State {
                phase,
                came_back: true,
                links: vec![link.clone()],
                settings: full(),
            }));
        }
        let station = Station {
            network: "x".repeat(32),
            strength: -90,
            open: false,
            usable: true,
        };
        survives(FromNet::Found(vec![station; FOUND_MAX]));
        for r in Refused::ALL {
            survives(FromNet::Refused(r));
        }
    }

    #[test]
    fn only_possible_addresses_are_taken() {
        let ok = [
            fixed("192.168.1.5", 24, "192.168.1.1", &["9.9.9.9"]),
            fixed("10.0.0.1", 8, "", &[]),
            fixed("10.0.0.1", 30, "10.0.0.2", &[]),
        ];
        assert!(ok.iter().all(Address::is_possible));
        for bad in [
            fixed("192.168.1.0", 24, "", &[]),
            fixed("192.168.1.255", 24, "", &[]),
            fixed("192.168.1.5", 0, "", &[]),
            fixed("192.168.1.5", 31, "", &[]),
            fixed("192.168.1.5", 200, "", &[]),
            fixed("192.168.1.5", 24, "192.168.2.1", &[]),
            fixed("192.168.1.5", 24, "192.168.1.5", &[]),
            fixed("127.0.0.1", 8, "", &[]),
            fixed("224.0.0.1", 24, "", &[]),
            fixed("0.0.0.5", 24, "", &[]),
            fixed("192.168.1.5", 24, "", &["0.0.0.0"]),
        ] {
            assert!(!bad.is_possible(), "{bad:?}");
        }
    }

    #[test]
    fn names_and_passwords_cannot_break_out() {
        assert!(full().is_possible());
        let with = |change: fn(&mut Wireless)| {
            let mut s = full();
            change(s.wireless.as_mut().unwrap());
            s
        };
        for bad in [
            with(|w| w.network = String::new()),
            with(|w| w.network = "x".repeat(33)),
            with(|w| w.network = "a\nb".into()),
            with(|w| w.secret = Secret::New("short".into())),
            with(|w| w.secret = Secret::New("x".repeat(64))),
            with(|w| w.secret = Secret::New("pass\nword1".into())),
            with(|w| w.secret = Secret::New("passw\u{f6}rter".into())),
        ] {
            assert!(!bad.is_possible(), "{bad:?}");
        }
        // A new line does not even arrive.
        let mut inbox = Inbox::<ToNet>::default();
        encode(
            &ToNet::Try(with(|w| w.network = "a\nb".into())),
            inbox.space(),
        );
        assert!(inbox.next().is_err());
        // And no password gets into a log.
        assert!(!format!("{:?}", full()).contains("horse"));
    }
}
