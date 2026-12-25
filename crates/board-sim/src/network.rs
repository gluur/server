use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use gluur_core::board::Network;
use gluur_core::net::{Address, Link, Secret, Settings, Station, Wireless};

/// The simulated networks do not let in anybody with this password.
const WRONG: &str = "wrong password";

/// A network that is only a record. The simulator never touches the one of the PC. The addresses are those for examples, RFC 5737.
pub struct SimNetwork {
    record: File,
    used: Settings,
}

impl SimNetwork {
    pub(crate) fn new(record: &Path) -> io::Result<Self> {
        Ok(SimNetwork {
            record: OpenOptions::new().append(true).create(true).open(record)?,
            used: Settings::default(),
        })
    }
}

fn stations() -> Vec<Station> {
    let s = |network: &str, strength, open, usable| Station {
        network: network.into(),
        strength,
        open,
        usable,
    };
    vec![
        s("Home", -48, false, true),
        s("Caf\u{e9} <b>\"1\"</b>", -63, true, true),
        s("Workshop", -74, false, true),
        s("Office", -81, false, false),
    ]
}

fn text(a: &Address) -> String {
    match a {
        Address::Auto => "automatic".into(),
        Address::Fixed {
            address,
            prefix,
            router,
            dns,
        } => format!("{address}/{prefix} router {router:?} dns {dns:?}"),
    }
}

fn addresses(a: &Address, automatic: &str) -> Vec<String> {
    match a {
        Address::Auto => vec![automatic.into(), "fe80::6b:76ff:fe6d:1/64".into()],
        Address::Fixed {
            address, prefix, ..
        } => vec![format!("{address}/{prefix}")],
    }
}

/// How strong the network is, if we get into it.
fn reached(w: &Wireless) -> Option<i8> {
    let s = stations().into_iter().find(|s| s.network == w.network)?;
    let may = match &w.secret {
        Secret::New(p) => !s.open && p != WRONG,
        _ => s.open,
    };
    may.then_some(s.strength)
}

impl Network for SimNetwork {
    fn links(&mut self) -> Vec<Link> {
        let wireless = self.used.wireless.as_ref();
        let inside = wireless.and_then(|w| Some((w, reached(w)?)));
        vec![
            Link {
                wireless: false,
                connected: true,
                hardware: [2, 0x6b, 0x76, 0x6d, 0, 1],
                addresses: addresses(&self.used.wired, "192.0.2.10/24"),
                network: None,
            },
            Link {
                wireless: true,
                connected: inside.is_some(),
                hardware: [2, 0x6b, 0x76, 0x6d, 0, 2],
                addresses: inside
                    .map(|(w, _)| addresses(&w.address, "198.51.100.23/24"))
                    .unwrap_or_default(),
                network: inside.map(|(w, s)| (w.network.clone(), s)),
            },
        ]
    }

    fn scan(&mut self) -> io::Result<Vec<Station>> {
        Ok(stations())
    }

    fn apply(&mut self, _: Option<&Settings>, now: &Settings) -> io::Result<()> {
        self.used = now.clone();
        let wireless = now.wireless.as_ref().map_or("off".into(), |w| {
            let secret = match w.secret {
                Secret::New(_) => "with a password",
                _ => "open",
            };
            let hidden = if w.hidden { " hidden" } else { "" };
            format!("{:?}{hidden} {secret} {}", w.network, text(&w.address))
        });
        writeln!(
            self.record,
            "wired {}, wireless {wireless}",
            text(&now.wired)
        )
    }
}
