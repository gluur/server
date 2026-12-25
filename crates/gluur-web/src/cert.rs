//! The certificate, made at the first start.

use std::io;
use std::path::Path;
use std::sync::Arc;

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

/// Loads the certificate from the state folder, or makes it. Returns the settings for TLS and the SHA-256 fingerprint.
pub fn load(state: &Path, names: Vec<String>) -> io::Result<(Arc<ServerConfig>, String)> {
    let (cert_file, key_file) = (state.join("tls.crt"), state.join("tls.key"));
    if !key_file.exists() || !cert_file.exists() {
        let (cert, key) = create(names)?;
        files::save(&key_file, key.as_bytes())?;
        files::save(&cert_file, cert.as_bytes())?;
    }
    let chain = CertificateDer::pem_file_iter(&cert_file)
        .map_err(other)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(other)?;
    let key = PrivateKeyDer::from_pem_file(&key_file).map_err(other)?;
    let first = chain
        .first()
        .ok_or_else(|| other("tls.crt has no certificate"))?;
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
        .with_single_cert(chain, key)
        .map_err(other)?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        config.ignore_client_order = true;
    }
    Ok((Arc::new(config), fingerprint))
}
