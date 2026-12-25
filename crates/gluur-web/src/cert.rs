//! The certificate: made at the first start, or given by the owner.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustls::ServerConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use sha2::{Digest, Sha256};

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

/// The certificate that we made, or a new one.
fn ours(state: &Path, names: &[String]) -> io::Result<(Arc<ServerConfig>, String)> {
    let (cert_file, key_file) = (state.join("tls.crt"), state.join("tls.key"));
    if !key_file.exists() || !cert_file.exists() {
        let (cert, key) = create(names.to_vec())?;
        files::save(&key_file, key.as_bytes())?;
        files::save(&cert_file, cert.as_bytes())?;
    }
    let read = |f| std::fs::read_to_string(f);
    settings(&(read(key_file)? + &read(cert_file)?))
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
}

/// The largest file that the owner may give.
pub const SIZE: usize = 32 * 1024;

impl Certificate {
    pub fn load(state: &Path, names: Vec<String>) -> io::Result<Self> {
        let given = match std::fs::read_to_string(state.join(GIVEN)) {
            Ok(text) => settings(&text)
                .map_err(|e| crate::log(&format!("{GIVEN} does not work: {e}")))
                .ok(),
            Err(_) => None,
        };
        let from_owner = given.is_some();
        let (config, fingerprint) = match given {
            Some(g) => g,
            None => ours(state, &names)?,
        };
        let now = Now {
            config,
            fingerprint,
            from_owner,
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

    /// Uses another certificate from now on. `Ok(false)` if it does not work.
    pub fn replace(&self, text: &str) -> io::Result<bool> {
        let Ok((config, fingerprint)) = settings(text) else {
            return Ok(false);
        };
        files::save(&self.state.join(GIVEN), text.as_bytes())?;
        *self.now() = Now {
            config,
            fingerprint,
            from_owner: true,
        };
        Ok(true)
    }

    /// Back to the one that we made.
    pub fn reset(&self) -> io::Result<()> {
        let (config, fingerprint) = ours(&self.state, &self.names)?;
        files::remove(&self.state.join(GIVEN))?;
        *self.now() = Now {
            config,
            fingerprint,
            from_owner: false,
        };
        Ok(())
    }
}

/// The key and the certificates from the owner, in one file, so that a power cut cannot leave two that do not fit.
pub const GIVEN: &str = "own-certificate.pem";

#[cfg(test)]
mod tests {
    use super::*;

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
