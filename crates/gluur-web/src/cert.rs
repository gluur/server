//! The certificate: made at the first start, or given by the owner.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use gluur_core::names;
use rustls::ServerConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};
use x509_cert::der::Decode;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::ext::pkix::name::GeneralName;

use crate::files;

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// `ring` has no post-quantum key exchange, which is why `rustls` marks it as deprecated. See notes/milestone-0.md.
#[allow(deprecated)]
fn provider() -> CryptoProvider {
    let mut p = rustls::crypto::ring::default_provider();
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        // Without instructions for AES, ChaCha20 is faster, and its speed does not depend on the data.
        p.cipher_suites
            .sort_by_key(|s| s.suite() != rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256);
    }
    p
}

fn create(names: Vec<String>) -> io::Result<(String, String)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(other)?;
    let mut params = rcgen::CertificateParams::new(names).map_err(other)?;
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Gluur");
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
    // The device may not know the time yet, so do not start "now".
    params.not_before = rcgen::date_time_ymd(2025, 1, 1);
    params.not_after = rcgen::date_time_ymd(2049, 12, 31);
    let cert = params.self_signed(&key).map_err(other)?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// The settings for TLS with this certificate, and its SHA-256 fingerprint. `text` has the key and the chain in PEM form, in any order.
pub fn settings(text: &str) -> io::Result<(Arc<ServerConfig>, String)> {
    let chain = CertificateDer::pem_slice_iter(text.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(other)?;
    let key = PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(other)?;
    let first = chain
        .first()
        .ok_or_else(|| other("there is no certificate"))?;
    let fingerprint = Sha256::digest(first)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");

    // Every browser that can show our page has TLS 1.3, so nothing older is offered.
    let mut config = ServerConfig::builder_with_provider(Arc::new(provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(other)?
        .with_no_client_auth()
        // This also checks that the key belongs to the first certificate.
        .with_single_cert(chain, key)
        .map_err(other)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        config.ignore_client_order = true;
    }
    Ok((Arc::new(config), fingerprint))
}

/// What a certificate says about itself. It is only for people: nothing here decides whether it works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    /// The common name. Many newer certificates have none.
    pub name: String,
    /// The names and addresses that browsers compare with the address bar, the first ones.
    pub names: Vec<String>,
    /// So many more there are.
    pub more: usize,
    /// In seconds since 1970.
    pub from: u64,
    pub until: u64,
}

const NAMES_SHOWN: usize = 10;
/// A name of a computer has at most 253 letters.
const NAME_MAX: usize = 253;

/// `None` if it cannot be read, for example because of a kind of date that nobody uses.
fn about(text: &str) -> Option<About> {
    let first = CertificateDer::from_pem_slice(text.as_bytes()).ok()?;
    let c = x509_cert::Certificate::from_der(&first).ok()?;
    let c = c.tbs_certificate();
    let name = c.subject().common_name().ok().flatten();
    let name = name.map(|n| names::clean(&n.value(), NAME_MAX));
    let other = c.get_extension::<SubjectAltName>().ok().flatten();
    let mut all: Vec<String> = other
        .iter()
        .flat_map(|(_, n)| &n.0)
        .filter_map(|n| match n {
            GeneralName::DnsName(n) => Some(names::clean(n.as_str(), NAME_MAX)),
            GeneralName::IpAddress(a) => {
                let a = a.as_bytes();
                let v4 = <[u8; 4]>::try_from(a).map(IpAddr::from);
                let v6 = || <[u8; 16]>::try_from(a).map(IpAddr::from);
                Some(v4.or_else(|_| v6()).ok()?.to_string())
            }
            _ => None,
        })
        .filter(|n| !n.is_empty())
        .collect();
    let more = all.len().saturating_sub(NAMES_SHOWN);
    all.truncate(NAMES_SHOWN);
    Some(About {
        name: name.unwrap_or_default(),
        names: all,
        more,
        from: c.validity().not_before.to_unix_duration().as_secs(),
        until: c.validity().not_after.to_unix_duration().as_secs(),
    })
}

/// The certificate that we made, or a new one.
fn ours(state: &Path, names: &[String]) -> io::Result<Now> {
    let (cert_file, key_file) = (state.join("tls.crt"), state.join("tls.key"));
    if !key_file.exists() || !cert_file.exists() {
        let (cert, key) = create(names.to_vec())?;
        files::save(&key_file, key.as_bytes())?;
        files::save(&cert_file, cert.as_bytes())?;
    }
    let read = |f| std::fs::read_to_string(f);
    Now::new(&(read(key_file)? + &read(cert_file)?), false)
}

/// The certificate that new connections get: one from the owner, or the one that we made ourselves at the first start.
pub struct Certificate {
    state: PathBuf,
    names: Vec<String>,
    now: Mutex<Now>,
}

struct Now {
    config: Arc<ServerConfig>,
    fingerprint: String,
    from_owner: bool,
    about: Option<About>,
}

impl Now {
    fn new(text: &str, from_owner: bool) -> io::Result<Self> {
        let (config, fingerprint) = settings(text)?;
        Ok(Now {
            config,
            fingerprint,
            from_owner,
            about: about(text),
        })
    }
}

/// The largest file that the owner may give.
pub const SIZE: usize = 32 * 1024;

impl Certificate {
    pub fn load(state: &Path, names: Vec<String>) -> io::Result<Self> {
        let given = match std::fs::read_to_string(state.join(GIVEN)) {
            Ok(text) => Now::new(&text, true)
                .map_err(|e| crate::log(&format!("{GIVEN} does not work: {e}")))
                .ok(),
            Err(_) => None,
        };
        let now = match given {
            Some(g) => g,
            None => ours(state, &names)?,
        };
        Ok(Certificate {
            state: state.to_owned(),
            names,
            now: Mutex::new(now),
        })
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn config(&self) -> Arc<ServerConfig> {
        self.now().config.clone()
    }

    /// The fingerprint, and whether it is from the owner.
    pub fn info(&self) -> (String, bool) {
        let now = self.now();
        (now.fingerprint.clone(), now.from_owner)
    }

    pub fn about(&self) -> Option<About> {
        self.now().about.clone()
    }

    /// Uses another certificate from now on. `Ok(false)` if it does not work.
    pub fn replace(&self, text: &str) -> io::Result<bool> {
        let Ok(now) = Now::new(text, true) else {
            return Ok(false);
        };
        files::save(&self.state.join(GIVEN), text.as_bytes())?;
        *self.now() = now;
        Ok(true)
    }

    /// Back to the one that we made.
    pub fn reset(&self) -> io::Result<()> {
        let now = ours(&self.state, &self.names)?;
        files::remove(&self.state.join(GIVEN))?;
        *self.now() = now;
        Ok(())
    }
}

/// The key and the certificates from the owner, in one file, so that a power cut cannot leave two that do not fit.
pub const GIVEN: &str = "own-certificate.pem";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_for_what_and_how_long_it_is() {
        let (cert, _) = create(vec!["gluur.local".into(), "192.0.2.7".into()]).unwrap();
        let ours = about(&cert).unwrap();
        let day = |y, m, d| rcgen::date_time_ymd(y, m, d).unix_timestamp() as u64;
        assert_eq!(
            ours,
            About {
                name: "Gluur".into(),
                names: vec!["gluur.local".into(), "192.0.2.7".into()],
                more: 0,
                from: day(2025, 1, 1),
                until: day(2049, 12, 31),
            }
        );
        // No common name, many other names, and one that wants to look like something else.
        let key = rcgen::KeyPair::generate().unwrap();
        let mut names: Vec<_> = (0..12).map(|n| format!("n{n}.example.org")).collect();
        names.push("2001:db8::1".into());
        let mut params = rcgen::CertificateParams::new(names).unwrap();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.not_before = rcgen::date_time_ymd(1999, 1, 1);
        params.not_after = rcgen::date_time_ymd(2060, 2, 3);
        let cert = params.self_signed(&key).unwrap().pem();
        let a = about(&cert).unwrap();
        assert_eq!((a.name.as_str(), a.names.len(), a.more), ("", 10, 3));
        assert_eq!((a.from, a.until), (day(1999, 1, 1), day(2060, 2, 3)));
        let hostile = "kvm\u{202e}\n<b>\"x";
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, hostile);
        params.subject_alt_names.clear();
        let a = about(&params.self_signed(&key).unwrap().pem()).unwrap();
        assert_eq!((a.name.as_str(), a.names.len()), ("kvm <b>x", 0));
        assert_eq!(about("x"), None);
    }

    #[test]
    fn a_certificate_of_the_owner_is_used_and_can_be_removed() {
        let dir = std::env::temp_dir().join(format!("gluur-cert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = Certificate::load(&dir, vec!["gluur.local".into()]).unwrap();
        let (first, from_owner) = c.info();
        assert!(!from_owner);
        let (cert, key) = create(vec!["kvm.example.org".into()]).unwrap();
        let (_, other_key) = create(vec!["kvm.example.org".into()]).unwrap();
        let broken = cert[..200].to_owned() + &key;
        for bad in [
            "",
            "text",
            &cert,
            &key,
            &(cert.clone() + &other_key),
            &broken,
        ] {
            assert!(!c.replace(bad).unwrap(), "{bad}");
        }
        assert_eq!(c.info(), (first.clone(), false));
        assert!(c.replace(&(cert + &key)).unwrap());
        let (second, from_owner) = c.info();
        assert!(from_owner && second != first);

        let c = Certificate::load(&dir, vec![]).unwrap();
        assert_eq!(c.info(), (second, true));
        c.reset().unwrap();
        assert_eq!(c.info(), (first.clone(), false));
        // One that broke on the disk does not keep the server from starting.
        std::fs::write(dir.join(GIVEN), "x").unwrap();
        assert_eq!(
            Certificate::load(&dir, vec![]).unwrap().info(),
            (first, false)
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
