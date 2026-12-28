//! TLS 1.3 in memory: only the server's side is timed.

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gluur_web::X25519_MLKEM768;
use ml_kem::{Decapsulate, DecapsulationKey768, Kem, KeyExport, MlKem768};
use rustls::client::Resumption;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
    ring::kx_group::X25519,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::{
    CipherSuite, ClientConfig, ClientConnection, DigitallySignedStruct, HandshakeKind, NamedGroup,
    RootCertStore, ServerConfig, ServerConnection, SignatureScheme,
};

use crate::{Result, mb_per_s, repeat};

const CHUNK: usize = 16 * 1024;
const TIME: Duration = Duration::from_millis(1200);

/// `rustls` marks this as deprecated because it has no post-quantum key exchange; see notes/milestone-0.md.
#[allow(deprecated)]
pub fn ring() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// The post-quantum key exchange of the server, with the side of a client added, which the server does not have. Only the server's is timed.
#[derive(Debug)]
struct Hybrid;

struct Started(DecapsulationKey768, Box<dyn ActiveKeyExchange>, Vec<u8>);

impl SupportedKxGroup for Hybrid {
    fn name(&self) -> NamedGroup {
        X25519_MLKEM768.name()
    }
    fn start(&self) -> std::result::Result<Box<dyn ActiveKeyExchange>, rustls::Error> {
        let (private, public) = MlKem768::generate_keypair();
        let x25519 = X25519.start()?;
        let share = [&public.to_bytes()[..], x25519.pub_key()].concat();
        Ok(Box::new(Started(private, x25519, share)))
    }
    fn start_and_complete(
        &self,
        share: &[u8],
    ) -> std::result::Result<CompletedKeyExchange, rustls::Error> {
        X25519_MLKEM768.start_and_complete(share)
    }
}

impl ActiveKeyExchange for Started {
    fn complete(self: Box<Self>, share: &[u8]) -> std::result::Result<SharedSecret, rustls::Error> {
        let wrong = || rustls::Error::General("wrong share".into());
        let (text, key) = share.split_at_checked(1088).ok_or_else(wrong)?;
        let first = self.0.decapsulate(text.try_into().map_err(|_| wrong())?);
        let second = self.1.complete(key)?;
        Ok([&first[..], second.secret_bytes()].concat().into())
    }
    fn pub_key(&self) -> &[u8] {
        &self.2
    }
    fn group(&self) -> NamedGroup {
        X25519_MLKEM768.name()
    }
}

/// Like the server: its own certificates have a P-384 key.
pub fn configs(provider: CryptoProvider) -> Result<(Arc<ServerConfig>, Arc<ClientConfig>)> {
    configs_with(provider, &rcgen::PKCS_ECDSA_P384_SHA384)
}

fn configs_with(
    provider: CryptoProvider,
    kind: &'static rcgen::SignatureAlgorithm,
) -> Result<(Arc<ServerConfig>, Arc<ClientConfig>)> {
    let key = rcgen::KeyPair::generate_for(kind)?;
    let params = rcgen::CertificateParams::new(vec!["localhost".into()])?;
    let cert = params.self_signed(&key)?.der().clone();
    let der = PrivateKeyDer::try_from(key.serialize_der())?;
    let provider = Arc::new(provider);
    let versions = &[&rustls::version::TLS13];
    let server = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(versions)?
        .with_no_client_auth()
        .with_single_cert(vec![cert.clone()], der)?;
    let mut roots = RootCertStore::empty();
    roots.add(cert)?;
    let client = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok((Arc::new(server), Arc::new(client)))
}

/// A client that trusts any certificate, for a server whose certificate it cannot know.
pub fn any_certificate(provider: CryptoProvider) -> Result<ClientConfig> {
    let provider = Arc::new(provider);
    Ok(ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
        .with_no_client_auth())
}

#[derive(Debug)]
struct AnyCertificate(Arc<CryptoProvider>);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Connects the two and returns the time the server needed.
fn handshake(
    configs: &(Arc<ServerConfig>, Arc<ClientConfig>),
) -> Result<(ServerConnection, ClientConnection, Duration)> {
    let mut client = ClientConnection::new(configs.1.clone(), ServerName::try_from("localhost")?)?;
    let start = Instant::now();
    let mut server = ServerConnection::new(configs.0.clone())?;
    let mut spent = start.elapsed();
    while client.is_handshaking()
        || server.is_handshaking()
        || client.wants_write()
        || server.wants_write()
    {
        let mut wire = Vec::new();
        while client.wants_write() {
            client.write_tls(&mut wire)?;
        }
        let start = Instant::now();
        let mut rest = &wire[..];
        while !rest.is_empty() {
            server.read_tls(&mut rest)?;
            server.process_new_packets()?;
        }
        let mut wire = Vec::new();
        while server.wants_write() {
            server.write_tls(&mut wire)?;
        }
        spent += start.elapsed();
        let mut rest = &wire[..];
        while !rest.is_empty() {
            client.read_tls(&mut rest)?;
            client.process_new_packets()?;
        }
    }
    Ok((server, client, spent))
}

fn suite(name: &str, provider: &CryptoProvider, id: CipherSuite) -> Result<()> {
    let mut provider = provider.clone();
    provider.cipher_suites.retain(|s| s.suite() == id);
    let configs = configs(provider)?;
    let label = match id {
        CipherSuite::TLS13_CHACHA20_POLY1305_SHA256 => "ChaCha20-Poly1305",
        _ => "AES-128-GCM",
    };

    let (mut server, mut client, _) = handshake(&configs)?;
    let plain = vec![0x5a; CHUNK];
    let mut wire = Vec::with_capacity(2 * CHUNK);
    let (n, t) = repeat(TIME, || {
        wire.clear();
        server.writer().write_all(&plain)?;
        while server.wants_write() {
            server.write_tls(&mut wire)?;
        }
        Ok(())
    })?;
    println!(
        "tls {name} {label}: send {:.1} MB/s",
        mb_per_s(n as usize * CHUNK, t)
    );

    // Encrypt a little at a time on the client's side, outside the measured time.
    let mut got = vec![0; CHUNK];
    let (mut bytes, mut spent) = (0, Duration::ZERO);
    let begin = Instant::now();
    while begin.elapsed() < 2 * TIME {
        wire.clear();
        client.writer().write_all(&plain)?;
        while client.wants_write() {
            client.write_tls(&mut wire)?;
        }
        let start = Instant::now();
        let mut rest = &wire[..];
        while !rest.is_empty() {
            server.read_tls(&mut rest)?;
            let ready = server.process_new_packets()?.plaintext_bytes_to_read();
            server.reader().read_exact(&mut got[..ready])?;
            bytes += ready;
        }
        spent += start.elapsed();
    }
    println!(
        "tls {name} {label}: receive {:.1} MB/s",
        mb_per_s(bytes, spent)
    );
    Ok(())
}

/// What a new connection costs the server, with each kind of key, and what it costs when the client was here before.
fn connections() -> Result<()> {
    let kinds = [
        ("P-256", &rcgen::PKCS_ECDSA_P256_SHA256),
        ("P-384", &rcgen::PKCS_ECDSA_P384_SHA384),
    ];
    for (name, kind) in kinds {
        let (n, t) = repeat(TIME, || {
            let key = rcgen::KeyPair::generate_for(kind)?;
            rcgen::CertificateParams::new(vec!["localhost".into()])?.self_signed(&key)?;
            Ok(())
        })?;
        println!("tls new certificate, {name}: {:.2} ms", ms(t, n));
        let mut all = ring();
        all.kx_groups.insert(0, &Hybrid);
        for group in &all.kx_groups {
            let mut provider = all.clone();
            provider.kx_groups = vec![*group];
            let (server, client) = configs_with(provider, kind)?;
            for again in [false, true] {
                let mut client = (*client).clone();
                if !again {
                    client.resumption = Resumption::disabled();
                }
                let configs = (server.clone(), Arc::new(client));
                let expected = match again {
                    false => HandshakeKind::Full,
                    true => HandshakeKind::Resumed,
                };
                // The first one of a client is never a repeated one.
                handshake(&configs)?;
                let (mut spent, mut n) = (Duration::ZERO, 0);
                while spent < TIME / 2 {
                    let (s, _, t) = handshake(&configs)?;
                    if s.handshake_kind() != Some(expected) {
                        return Err(format!("{:?}", s.handshake_kind()).into());
                    }
                    (spent, n) = (spent + t, n + 1);
                }
                println!(
                    "tls connection, certificate {name}, {:?}, {}: server side {:.2} ms",
                    group.name(),
                    if again { "again" } else { "new" },
                    ms(spent, n)
                );
            }
        }
    }
    Ok(())
}

fn ms(t: Duration, n: u32) -> f64 {
    t.as_secs_f64() * 1e3 / f64::from(n)
}

pub fn run() -> Result<()> {
    connections()?;
    for (name, provider) in [
        ("ring", ring()),
        ("rustcrypto", rustls_rustcrypto::provider()),
    ] {
        for id in [
            CipherSuite::TLS13_CHACHA20_POLY1305_SHA256,
            CipherSuite::TLS13_AES_128_GCM_SHA256,
        ] {
            suite(name, &provider, id)?;
        }
    }
    Ok(())
}
