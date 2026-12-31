//! The one connection to the server, and whose certificates count there.

use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{
    CertificateError, ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore,
    SignatureScheme, StreamOwned,
};

use crate::place::Address;
use crate::{Done, Problem, Why};

/// For one step on the network.
const STEP: Duration = Duration::from_secs(15);
/// So many addresses of one name are tried.
const MOST: usize = 4;

pub type Tls = StreamOwned<ClientConnection, TcpStream>;

/// How to get to the server. It is read before this process loses the right to open files.
pub struct Way {
    pub resolvers: Vec<SocketAddr>,
    /// The device itself counts too. Only for tests.
    pub to_itself: bool,
}

/// Whether the server can be there. It is normally in the network of the owner, so private addresses count here. But nobody may use this to talk
/// to the programs of the device itself, or to many devices at once.
fn is_possible(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => {
            let first = a.octets()[0];
            !(a.is_loopback() || a.is_broadcast() || first == 0 || first >= 224)
        }
        IpAddr::V6(a) => !(a.is_loopback() || a.is_unspecified() || a.is_multicast()),
    }
}

/// Whether both ends are at the same address, so on the same device.
fn is_own(s: &TcpStream) -> bool {
    match (s.peer_addr(), s.local_addr()) {
        (Ok(there), Ok(here)) => there.ip().to_canonical() == here.ip().to_canonical(),
        _ => true,
    }
}

impl Way {
    pub fn connect(&self, to: &Address) -> Done<TcpStream> {
        let all = match to.ip() {
            Some(ip) => vec![ip],
            None => gluur_look::dns::find(&to.host, &self.resolvers)
                .ok_or_else(|| Problem::new(Why::Name, "no name server answers"))?,
        };
        let text = format_args!("there is no address for {}", to.host).to_string();
        let mut problem = Problem::new(Why::Name, text);
        let good = |ip: &IpAddr| self.to_itself || is_possible(*ip);
        for ip in all.into_iter().filter(good).take(MOST) {
            let done = TcpStream::connect_timeout(&(ip, to.port).into(), STEP).and_then(|s| {
                s.set_read_timeout(Some(STEP))?;
                s.set_write_timeout(Some(STEP))?;
                s.set_nodelay(true)?;
                Ok(s)
            });
            match done {
                // An address in the network that is our own one leads to the programs of the device too.
                Ok(s) if !self.to_itself && is_own(&s) => {
                    problem = Problem::new(Why::Name, "this is the address of the device itself");
                }
                Ok(s) => return Ok(s),
                Err(e) => problem = Problem::new(Why::Network, e),
            }
        }
        Err(problem)
    }
}

/// `rustls` marks it because it has no post-quantum key exchange. See notes/tls.md. The secret of an account from outside is never sent, and
/// everything else that is said here is in the certificate, which every visitor sees.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn verifier(root: CertificateDer<'static>) -> Option<Arc<WebPkiServerVerifier>> {
    let mut roots = RootCertStore::empty();
    roots.add(root).ok()?;
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider())
        .build()
        .ok()
}

/// A connection to a server with a certificate of this root.
pub fn open(tcp: TcpStream, to: &Address, root: Vec<u8>) -> Done<Tls> {
    let root = verifier(root.into())
        .ok_or_else(|| Problem::new(Why::Root, "the root certificate cannot be used"))?;
    with(tcp, to, root)
}

fn with(tcp: TcpStream, to: &Address, verifier: Arc<dyn ServerCertVerifier>) -> Done<Tls> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Problem::new(Why::Site, e))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    let tls = ClientConnection::new(Arc::new(config), name(to)?)
        .map_err(|e| Problem::new(Why::Site, e))?;
    let mut tls = StreamOwned::new(tls, tcp);
    // Now, so that a wrong certificate shows before anything is sent.
    while tls.conn.is_handshaking() {
        tls.conn.complete_io(&mut tls.sock).map_err(on_the_way)?;
    }
    Ok(tls)
}

fn name(to: &Address) -> Done<ServerName<'static>> {
    ServerName::try_from(to.host.clone()).map_err(|e| Problem::new(Why::Name, e))
}

/// What went wrong on an open connection.
pub fn on_the_way(e: io::Error) -> Problem {
    use CertificateError as C;
    let tls = e.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>());
    let why = match tls {
        Some(rustls::Error::InvalidCertificate(
            C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. },
        )) => Why::Clock,
        Some(rustls::Error::InvalidCertificate(_)) => Why::Root,
        Some(_) => Why::Site,
        None => Why::Cut,
    };
    Problem::new(why, e)
}

/// Takes every certificate and remembers it. The other side must still have its key. Nothing secret goes over such a connection, and what comes
/// from it only counts after a person has compared it.
#[derive(Debug)]
struct Curious {
    provider: Arc<CryptoProvider>,
    seen: Mutex<Vec<CertificateDer<'static>>>,
}

impl ServerCertVerifier for Curious {
    fn verify_server_cert(
        &self,
        own: &CertificateDer<'_>,
        others: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let all = std::iter::once(own).chain(others);
        *self.seen.lock().unwrap_or_else(PoisonError::into_inner) =
            all.map(|c| c.clone().into_owned()).collect();
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        text: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(text, cert, signed, known)
    }

    fn verify_tls13_signature(
        &self,
        text: &[u8],
        cert: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let known = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(text, cert, signed, known)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        let known = &self.provider.signature_verification_algorithms;
        known.supported_schemes()
    }
}

/// A connection to a server that nobody has confirmed yet, and the certificates that it shows.
pub fn look(tcp: TcpStream, to: &Address) -> Done<(Tls, Vec<CertificateDer<'static>>)> {
    let curious = Arc::new(Curious {
        provider: provider(),
        seen: Mutex::default(),
    });
    let tls = with(tcp, to, curious.clone())?;
    let seen = std::mem::take(&mut *curious.seen.lock().unwrap_or_else(PoisonError::into_inner));
    Ok((tls, seen))
}

/// Whether this is a root, and the certificates of the server come from it and are for its name.
pub fn fits(root: &CertificateDer<'_>, chain: &[CertificateDer<'_>], to: &Address) -> Done<bool> {
    use x509_cert::der::Decode;
    let signs_itself = x509_cert::Certificate::from_der(root).is_ok_and(|c| {
        let c = c.tbs_certificate();
        c.issuer() == c.subject()
    });
    let Some((own, others)) = chain.split_first().filter(|_| signs_itself) else {
        return Ok(false);
    };
    let Some(verifier) = verifier(root.clone().into_owned()) else {
        return Ok(false);
    };
    let done = verifier.verify_server_cert(own, others, &name(to)?, &[], UnixTime::now());
    Ok(done.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_address_in_the_network_is_the_device_too() {
        // This sends nothing. The system only chooses the address for it.
        let s = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        s.connect("192.0.2.1:9").unwrap();
        let own = s.local_addr().unwrap().ip();
        assert!(is_possible(own), "{own}");
        let there = std::net::TcpListener::bind((own, 0)).unwrap();
        let url = format!("https://{}/directory", there.local_addr().unwrap());
        let to = Address::read(&url).unwrap();
        let way = |to_itself| Way {
            resolvers: vec![],
            to_itself,
        };
        let problem = way(false).connect(&to).err().unwrap();
        assert_eq!(problem.why, Why::Name, "{}", problem.text);
        assert!(way(true).connect(&to).is_ok());
    }

    #[test]
    fn nobody_can_use_this_to_reach_the_device_itself() {
        for (ip, good) in [
            ("10.0.0.1", true),
            ("192.168.1.1", true),
            ("169.254.7.7", true),
            ("185.199.108.153", true),
            ("fd00::1", true),
            ("127.0.0.1", false),
            ("127.9.9.9", false),
            ("0.0.0.0", false),
            ("224.0.0.251", false),
            ("255.255.255.255", false),
            ("::1", false),
            ("::", false),
            ("ff02::1", false),
            ("::ffff:127.0.0.1", false),
        ] {
            assert_eq!(is_possible(ip.parse().unwrap()), good, "{ip}");
        }
    }
}
