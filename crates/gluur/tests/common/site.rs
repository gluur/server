//! The site with the list of updates and the resolver that knows it, as far as a device can see them.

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
}

pub struct Site {
    does: Arc<Mutex<Does>>,
    seen: Arc<Mutex<Seen>>,
    dir: Dir,
    resolver: String,
    port: u16,
}

/// A certificate that signs itself, and a server with it.
fn server(name: &str) -> (CertificateDer<'static>, Arc<ServerConfig>) {
    let key = KeyPair::generate().unwrap();
    let params = CertificateParams::new(vec![name.to_owned()]).unwrap();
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

fn resolver(does: &Mutex<Does>, seen: &Mutex<Seen>, socket: &UdpSocket) {
    let mut data = [0; 512];
    while let Ok((n, from)) = socket.recv_from(&mut data) {
        let mut all = data[..n].to_vec();
        seen.lock().unwrap().questions += 1;
        let does = does.lock().unwrap().clone();
        if does == Does::Silent {
            continue;
        }
        let parts: Vec<u8> = NAME
            .split('.')
            .flat_map(|p| [&[p.len() as u8], p.as_bytes()].concat())
            .collect();
        assert!(all[12..].starts_with(&parts), "another name");
        let is_v4 = all[n - 3] == 1;
        all[2] |= 0x80;
        if does == Does::NoName {
            all[3] |= 3;
        } else if is_v4 {
            all[7] = 1;
            all.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
        }
        socket.send_to(&all, from).unwrap();
    }
}

impl Site {
    pub fn start(does: Does) -> Self {
        let dir = Dir::new();
        let (cert, good) = server(NAME);
        let (other, other_name) = server("example.com");
        let (_, stranger) = server(NAME);
        std::fs::write(dir.0.join("root"), &cert).unwrap();
        std::fs::write(dir.0.join("other"), &other).unwrap();
        let does = Arc::new(Mutex::new(does));
        let seen = Arc::new(Mutex::new(Seen::default()));

        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = udp.local_addr().unwrap().to_string();
        let (d, s) = (does.clone(), seen.clone());
        std::thread::spawn(move || resolver(&d, &s, &udp));

        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        let (d, s) = (does.clone(), seen.clone());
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
                if !text.is_empty() {
                    let text = String::from_utf8(text).unwrap();
                    s.lock().unwrap().requests.push(text);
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
