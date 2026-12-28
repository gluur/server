//! The site with the list of updates, the two places of GitHub with the files, and the resolver that knows them, as far as a device can see
//! them.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, UdpSocket};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::common::Dir;

const NAME: &str = "gluur.github.io";
const FILES: &str = "github.com";
pub const STORE: &str = "release-assets.githubusercontent.com";

#[derive(Debug, Clone, PartialEq)]
pub enum Does {
    /// Sends these bytes.
    Answer(String),
    /// The resolver gives no answer.
    Silent,
    /// The resolver does not know the name.
    NoName,
    /// Another certificate for the right name, that nobody has signed.
    Stranger,
    /// A certificate that we trust, for another name.
    OtherName,
    /// Says nothing after the start of the connection.
    Hangs,
}

#[derive(Debug, Default, Clone)]
pub struct Seen {
    pub questions: usize,
    pub connections: usize,
    pub requests: Vec<String>,
    /// The names that somebody looked for.
    pub names: Vec<String>,
}

/// What GitHub does when somebody wants a file.
#[derive(Debug, Clone)]
pub struct Files {
    /// The answer of the first place.
    pub first: String,
    /// The address of the second one.
    pub address: [u8; 4],
    /// What the second one says before the file.
    pub head: String,
    pub data: Vec<u8>,
    /// How long it waits after each 64 KB.
    pub pause: Duration,
}

impl Files {
    /// All is well.
    pub fn new(data: Vec<u8>) -> Self {
        Files {
            first: format!(
                "HTTP/1.1 302 Found\r\nServer: github.com\r\nLocation: https://{STORE}/x/y?sig=a%2Bb&z=1\r\nContent-Length: 0\r\n\r\n"
            ),
            address: [127, 0, 0, 1],
            head: format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", data.len()),
            data,
            pause: Duration::ZERO,
        }
    }
}

pub struct Site {
    does: Arc<Mutex<Does>>,
    seen: Arc<Mutex<Seen>>,
    files: Arc<Mutex<Option<Files>>>,
    dir: Dir,
    resolver: String,
    port: u16,
}

/// A certificate that signs itself, and a server with it.
fn server(names: &[&str]) -> (CertificateDer<'static>, Arc<ServerConfig>) {
    let key = KeyPair::generate().unwrap();
    let params =
        CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
    let cert = params.self_signed(&key).unwrap().der().clone();
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], key)
        .unwrap();
    (cert, Arc::new(config))
}

fn resolver(
    does: &Mutex<Does>,
    seen: &Mutex<Seen>,
    files: &Mutex<Option<Files>>,
    socket: &UdpSocket,
) {
    let mut data = [0; 512];
    while let Ok((n, from)) = socket.recv_from(&mut data) {
        let mut all = data[..n].to_vec();
        seen.lock().unwrap().questions += 1;
        let does = does.lock().unwrap().clone();
        if does == Does::Silent {
            continue;
        }
        let (mut name, mut at) = (Vec::new(), 12);
        while all[at] != 0 {
            let end = at + 1 + usize::from(all[at]);
            name.push(String::from_utf8(all[at + 1..end].to_vec()).unwrap());
            at = end;
        }
        let name = name.join(".");
        seen.lock().unwrap().names.push(name.clone());
        let store = files.lock().unwrap().as_ref().map(|f| f.address);
        let address = match name.as_str() {
            STORE => store,
            NAME => Some([127, 0, 0, 1]),
            FILES => store.map(|_| [127, 0, 0, 1]),
            _ => None,
        };
        let is_v4 = all[n - 3] == 1;
        all[2] |= 0x80;
        match address {
            Some(a) if does != Does::NoName => {
                if is_v4 {
                    all[7] = 1;
                    all.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
                    all.extend(a);
                }
            }
            _ => all[3] |= 3,
        }
        socket.send_to(&all, from).unwrap();
    }
}

impl Site {
    pub fn start(does: Does) -> Self {
        let dir = Dir::new();
        let (cert, good) = server(&[NAME, FILES, STORE]);
        let (other, other_name) = server(&["example.com"]);
        let (_, stranger) = server(&[NAME]);
        std::fs::write(dir.0.join("root"), &cert).unwrap();
        std::fs::write(dir.0.join("other"), &other).unwrap();
        let does = Arc::new(Mutex::new(does));
        let seen = Arc::new(Mutex::new(Seen::default()));
        let files = Arc::new(Mutex::new(None::<Files>));

        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = udp.local_addr().unwrap().to_string();
        let (d, s, f) = (does.clone(), seen.clone(), files.clone());
        std::thread::spawn(move || resolver(&d, &s, &f, &udp));

        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        let (d, s, f) = (does.clone(), seen.clone(), files.clone());
        std::thread::spawn(move || {
            for link in tcp.incoming() {
                let link = link.unwrap();
                link.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                s.lock().unwrap().connections += 1;
                let does = d.lock().unwrap().clone();
                let config = match does {
                    Does::Stranger => &stranger,
                    Does::OtherName => &other_name,
                    _ => &good,
                };
                let tls = ServerConnection::new(config.clone()).unwrap();
                let mut tls = StreamOwned::new(tls, link);
                let mut text = Vec::new();
                let mut part = [0; 1000];
                while !text.ends_with(b"\r\n\r\n") {
                    match tls.read(&mut part) {
                        Ok(n) if n > 0 => text.extend_from_slice(&part[..n]),
                        _ => break,
                    }
                }
                let text = String::from_utf8(text).unwrap();
                if !text.is_empty() {
                    s.lock().unwrap().requests.push(text.clone());
                }
                let files = f.lock().unwrap().clone();
                if let Some(f) = files.filter(|_| !text.contains(&format!("Host: {NAME}\r\n"))) {
                    if text.contains(&format!("Host: {FILES}\r\n")) {
                        let _ = tls.write_all(f.first.as_bytes());
                        continue;
                    }
                    // Others can ask meanwhile.
                    std::thread::spawn(move || {
                        let mut good = tls.write_all(f.head.as_bytes()).is_ok();
                        for part in f.data.chunks(65536) {
                            good = good && tls.write_all(part).is_ok();
                            if !good {
                                break;
                            }
                            std::thread::sleep(f.pause);
                        }
                    });
                    continue;
                }
                match does {
                    Does::Answer(a) => {
                        let _ = tls.write_all(a.as_bytes());
                    }
                    // Until the device gives up.
                    Does::Hangs => drop(tls.read(&mut part)),
                    _ => {}
                }
            }
        });
        Site {
            does,
            seen,
            files,
            dir,
            resolver: address,
            port,
        }
    }

    /// For the option of the server. An hour has this many milliseconds.
    pub fn option(&self, hour: u32) -> String {
        self.with_root(hour, "root")
    }

    /// The device trusts only the certificate for the other name.
    pub fn option_for_other_name(&self, hour: u32) -> String {
        self.with_root(hour, "other")
    }

    fn with_root(&self, hour: u32, root: &str) -> String {
        let root = self.dir.0.join(root);
        format!("{},{},{},{hour}", self.resolver, self.port, root.display())
    }

    pub fn does(&self, what: Does) {
        *self.does.lock().unwrap() = what;
    }

    pub fn has(&self, files: Files) {
        *self.files.lock().unwrap() = Some(files);
    }

    pub fn seen(&self) -> MutexGuard<'_, Seen> {
        self.seen.lock().unwrap()
    }
}

/// A good answer with this list.
pub fn list(releases: &serde_json::Value) -> Does {
    let list = serde_json::json!({ "format": 1, "releases": releases }).to_string();
    let head = "HTTP/1.1 200 OK\r\nServer: GitHub.com\r\nContent-Type: application/json";
    Does::Answer(format!(
        "{head}\r\nContent-Length: {}\r\n\r\n{list}",
        list.len()
    ))
}
