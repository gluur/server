//! The network settings, as the browser sees them. The net role does everything and checks everything.

use std::io;
use std::net::Ipv4Addr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gluur_core::link::{Inbox, encode};
use gluur_core::net::{Address, FromNet, Phase, Secret, Settings, State, Station, ToNet, Wireless};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::time::timeout;

/// Longer than the net role needs to look for wireless networks.
const ANSWER: Duration = Duration::from_secs(30);

pub struct Net {
    possible: bool,
    /// A connection that nobody has used yet.
    new: Mutex<Option<UnixStream>>,
    role: Arc<tokio::sync::Mutex<Option<UnixStream>>>,
}

impl Net {
    pub fn new(possible: bool) -> Self {
        Net {
            possible,
            new: Mutex::default(),
            role: Arc::default(),
        }
    }

    pub fn is_possible(&self) -> bool {
        self.possible
    }

    pub fn connected(&self, role: UnixStream) {
        *self.new.lock().unwrap_or_else(PoisonError::into_inner) = Some(role);
    }

    /// Asks the role. `None`: it is not there now.
    pub async fn ask(&self, message: ToNet) -> Option<FromNet> {
        let mut role = self.role.clone().lock_owned().await;
        let new = self
            .new
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if new.is_some() {
            *role = new;
        }
        // On its own, because the browser may go away, and the answer must not wait there for the next question.
        let asked = tokio::spawn(async move {
            let socket = role.as_mut()?;
            match timeout(ANSWER, exchange(socket, &message)).await {
                Ok(Ok(answer)) => Some(answer),
                _ => {
                    *role = None;
                    None
                }
            }
        });
        asked.await.ok()?
    }
}

async fn exchange(socket: &mut UnixStream, message: &ToNet) -> io::Result<FromNet> {
    let mut out = Vec::new();
    encode(message, &mut out);
    socket.write_all(&out).await?;
    let mut inbox = Inbox::default();
    loop {
        if let Some(answer) = inbox.next().map_err(io::Error::other)? {
            return Ok(answer);
        }
        if socket.read_buf(inbox.space()).await? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixed {
    address: Ipv4Addr,
    prefix: u8,
    router: Option<Ipv4Addr>,
    dns: Vec<Ipv4Addr>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Radio {
    network: String,
    open: bool,
    /// Without one, and if the network is not open, the known one stays.
    secret: Option<String>,
    hidden: bool,
    address: Option<Fixed>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct New {
    pub password: String,
    /// Without an address it comes from the router.
    wired: Option<Fixed>,
    wireless: Option<Radio>,
}

fn address(f: Option<Fixed>) -> Address {
    f.map_or(Address::Auto, |f| Address::Fixed {
        address: f.address,
        prefix: f.prefix,
        router: f.router,
        dns: f.dns,
    })
}

impl New {
    /// The password of the owner, and the settings.
    pub fn split(self) -> (String, Settings) {
        let wireless = self.wireless.map(|w| Wireless {
            network: w.network,
            secret: match w.secret {
                _ if w.open => Secret::None,
                None => Secret::Same,
                Some(s) => Secret::New(s),
            },
            hidden: w.hidden,
            address: address(w.address),
        });
        let wired = address(self.wired);
        (self.password, Settings { wired, wireless })
    }
}

fn shown(a: &Address) -> Value {
    match a {
        Address::Auto => Value::Null,
        Address::Fixed {
            address,
            prefix,
            router,
            dns,
        } => json!({ "address": address, "prefix": prefix, "router": router, "dns": dns }),
    }
}

pub fn state(s: &State) -> Value {
    let (phase, seconds) = match s.phase {
        Phase::Stored => ("stored", 0),
        Phase::Soon => ("soon", 0),
        Phase::Trial(n) => ("trial", n),
    };
    let links: Vec<Value> = s
        .links
        .iter()
        .map(|l| {
            let hardware = l.hardware.map(|b| format!("{b:02x}")).join(":");
            json!({
                "wireless": l.wireless,
                "connected": l.connected,
                "hardware": hardware,
                "addresses": l.addresses,
                "network": l.network.as_ref().map(|n| &n.0),
                "strength": l.network.as_ref().map(|n| n.1),
            })
        })
        .collect();
    let wireless = s.settings.wireless.as_ref().map(|w| {
        json!({
            "network": w.network,
            "open": w.secret == Secret::None,
            "hidden": w.hidden,
            "address": shown(&w.address),
        })
    });
    json!({
        "possible": true,
        "phase": phase,
        "seconds": seconds,
        "cameBack": s.came_back,
        "links": links,
        "wired": shown(&s.settings.wired),
        "wireless": wireless,
    })
}

pub fn found(all: &[Station]) -> Value {
    let one = |s: &Station| {
        json!({
            "network": s.network,
            "strength": s.strength,
            "open": s.open,
            "usable": s.usable,
        })
    };
    all.iter().map(one).collect()
}
