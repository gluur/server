//! The certificate: made at the first start, given by the owner, or from the ACME server of the owner.

use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base64::prelude::{BASE64_STANDARD, Engine as _};
use gluur_core::names;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::ServerCertVerifier;
use rustls::crypto::ring::kx_group::{SECP384R1, X25519};
use rustls::crypto::{CryptoProvider, SupportedKxGroup};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::ClientHello;
use rustls::sign::{CertifiedKey, SingleCertAndKey};
use rustls::{NamedGroup, RootCertStore, ServerConfig};
use sha2::{Digest, Sha256};
use x509_cert::der::Decode;
use x509_cert::ext::pkix::SubjectAltName;
use x509_cert::ext::pkix::name::GeneralName;

use crate::{acme, files, hybrid};

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// `rustls` marks `ring` as deprecated because it has no post-quantum key exchange. We bring our own.
#[allow(deprecated)]
fn provider(groups: &[&'static dyn SupportedKxGroup]) -> CryptoProvider {
    let mut p = rustls::crypto::ring::default_provider();
    p.kx_groups = groups.to_vec();
    if !cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
        // Without instructions for AES, ChaCha20 is faster, and its speed does not depend on the data.
        p.cipher_suites
            .sort_by_key(|s| s.suite() != rustls::CipherSuite::TLS13_CHACHA20_POLY1305_SHA256);
    }
    p
}

fn create(names: Vec<String>) -> io::Result<(String, String)> {
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).map_err(other)?;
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

/// The settings for TLS with one certificate.
///
/// There are two, because `rustls` puts P-384 before X25519, whatever order we give. Browsers offer both and send a key for X25519 only, so they
/// would need another round trip, and P-384 costs the device much more. See notes/tls.md.
#[derive(Clone)]
pub struct Tls {
    usual: Arc<ServerConfig>,
    /// For clients that have neither of the usual ones.
    p384: Arc<ServerConfig>,
    proof: Option<Arc<Proof>>,
}

/// The protocol of RFC 8737.
pub const PROOF: &[u8] = b"acme-tls/1";

/// Shows an ACME server that a name leads to us. It exists only while such a server wants to see it, and counts for nothing else.
pub struct Proof {
    /// The name in the first message of the other side.
    name: String,
    config: Arc<ServerConfig>,
}

impl Proof {
    /// With a certificate for only this name, which has the sum in it: RFC 8737, 3.
    pub fn new(name: &str, sum: &[u8]) -> io::Result<Self> {
        if sum.len() != 32 {
            return Err(other("a wrong sum"));
        }
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).map_err(other)?;
        let mut params = rcgen::CertificateParams::new(vec![name.to_owned()]).map_err(other)?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params.custom_extensions = vec![rcgen::CustomExtension::new_acme_identifier(sum)];
        let chain = vec![params.self_signed(&key).map_err(other)?.der().clone()];
        let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(other)?;
        let provider = Arc::new(provider(&[X25519, SECP384R1]));
        let key = provider.key_provider.load_private_key(key).map_err(other)?;
        // `with_single_cert` refuses this certificate, because `rustls` does not know what the sum in it means.
        let certified = Arc::new(CertifiedKey::new(chain, key));
        let mut config = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(other)?
            .with_no_client_auth()
            .with_cert_resolver(Arc::new(SingleCertAndKey::from(certified)));
        config.alpn_protocols = vec![PROOF.to_vec()];
        Ok(Proof {
            name: gluur_acme::name_in_hello(name),
            config: Arc::new(config),
        })
    }

    /// Only this protocol and only this name.
    fn is_for(&self, hello: &ClientHello<'_>) -> bool {
        let named = hello.server_name();
        hello.alpn().is_some_and(|a| a.eq([PROOF]))
            && named.is_some_and(|n| n.eq_ignore_ascii_case(&self.name))
    }
}

impl Tls {
    pub fn for_client(&self, hello: &ClientHello<'_>) -> Arc<ServerConfig> {
        if let Some(p) = self.proof.as_ref().filter(|p| p.is_for(hello)) {
            return p.config.clone();
        }
        let known = hello.named_groups().unwrap_or_default();
        let usual = [NamedGroup::X25519MLKEM768, NamedGroup::X25519];
        if usual.iter().any(|g| known.contains(g)) {
            self.usual.clone()
        } else {
            self.p384.clone()
        }
    }
}

/// The settings for TLS with this certificate, and its SHA-256 fingerprint. `text` has the key and the chain in PEM form, in any order.
pub fn settings(text: &str) -> io::Result<(Tls, String)> {
    let chain = CertificateDer::pem_slice_iter(text.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(other)?;
    let key = PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(other)?;
    let first = chain
        .first()
        .ok_or_else(|| other("there is no certificate"))?;
    let fingerprint = fingerprint(first);

    let usual = config(
        &[hybrid::X25519_MLKEM768, X25519],
        chain.clone(),
        key.clone_key(),
    )?;
    let mut p384 = config(&[SECP384R1], chain, key)?;
    p384.session_storage = usual.session_storage.clone();
    let tls = Tls {
        usual: Arc::new(usual),
        p384: Arc::new(p384),
        proof: None,
    };
    Ok((tls, fingerprint))
}

/// A certificate as people save it in a file.
pub fn pem(der: &[u8]) -> String {
    let text = BASE64_STANDARD.encode(der);
    let lines = text.as_bytes().chunks(64);
    let lines = lines.map(|l| String::from_utf8_lossy(l) + "\n");
    let lines = lines.collect::<String>();
    format!("-----BEGIN CERTIFICATE-----\n{lines}-----END CERTIFICATE-----\n")
}

/// The first certificate, if nobody else signed it. Then a program can trust it by itself.
fn alone(text: &str) -> Option<Vec<u8>> {
    let first = CertificateDer::from_pem_slice(text.as_bytes()).ok()?;
    let c = x509_cert::Certificate::from_der(&first).ok()?;
    let c = c.tbs_certificate();
    (c.issuer() == c.subject()).then(|| first.to_vec())
}

/// Whether a program that trusts only `root` accepts this certificate, as long as it is valid.
pub fn leads_to(text: &str, root: &[u8]) -> bool {
    let chain: Result<Vec<_>, _> = CertificateDer::pem_slice_iter(text.as_bytes()).collect();
    let (Ok(chain), Some(about)) = (chain, about(text)) else {
        return false;
    };
    let ([first, more @ ..], Some(name)) = (&chain[..], about.names.first()) else {
        return false;
    };
    let Ok(name) = ServerName::try_from(name.as_str()) else {
        return false;
    };
    let mut roots = RootCertStore::empty();
    if roots.add(CertificateDer::from(root)).is_err() {
        return false;
    }
    let time = UnixTime::since_unix_epoch(Duration::from_secs(about.until));
    WebPkiServerVerifier::builder_with_provider(Arc::new(roots), Arc::new(provider(&[X25519])))
        .build()
        .is_ok_and(|v| v.verify_server_cert(first, more, &name, &[], time).is_ok())
}

/// The SHA-256 sum of a certificate, as browsers show it.
pub fn fingerprint(der: &[u8]) -> String {
    let sum = Sha256::digest(der);
    let sum: Vec<_> = sum.iter().map(|b| format!("{b:02X}")).collect();
    sum.join(":")
}

fn config(
    groups: &[&'static dyn SupportedKxGroup],
    chain: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
) -> io::Result<ServerConfig> {
    // Every browser that can show our page has TLS 1.3, so nothing older is offered.
    let mut config = ServerConfig::builder_with_provider(Arc::new(provider(groups)))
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
    Ok(config)
}

/// The names of the device in a certificate of ours, in small letters.
fn dns_names(text: &str) -> Vec<String> {
    let first = CertificateDer::from_pem_slice(text.as_bytes()).ok();
    let c = first.and_then(|f| x509_cert::Certificate::from_der(&f).ok());
    let other = c.and_then(|c| {
        let found = c.tbs_certificate().get_extension::<SubjectAltName>();
        found.ok().flatten()
    });
    let all = other.iter().flat_map(|(_, n)| &n.0);
    all.filter_map(|n| match n {
        GeneralName::DnsName(n) => Some(n.as_str().to_ascii_lowercase()),
        _ => None,
    })
    .collect()
}

/// Every new certificate of ours has these.
const ALWAYS: [&str; 2] = ["gluur.local", "gluur"];
/// So many names a certificate can have in all. Somebody in the network could take one name after the other, and each new certificate makes the
/// browsers warn.
const NAMES_MAX: usize = 13;

/// Whether this is a name with the digits of the chip, like `gluur-1a2b`. A number that the network adds, like in `gluur-2`, is shorter.
fn has_chip_digits(name: &str) -> bool {
    name.strip_prefix("gluur-")
        .is_some_and(|d| d.len() >= 4 && d.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The host name of the system, when it is the one with the chip's digits.
fn chip_name() -> Option<String> {
    let system = rustix::system::uname();
    let name = system.nodename().to_str().ok()?.to_ascii_lowercase();
    has_chip_digits(&name).then_some(name)
}

/// The names of the device that a certificate is asked for. All may be empty.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wanted<'a> {
    /// Chosen by a person, or else the one of the device.
    pub host: &'a str,
    /// What the system announces now.
    pub used: &'a str,
    /// The one of the device, chosen or not.
    pub default: &'a str,
}

/// The names for a new certificate of ours, or `None` if the one that has `now` is good enough: for `used`, which may be empty, and with `own`,
/// when a person chose `host`, also for that and for the names of the device.
///
/// A new one always has the names of the device: its default, `chip`, and those with the chip's digits that are in `now`. So they stay when
/// somebody chooses a name and later clears it.
///
/// While the device keeps its name, the names of before stay. Then two devices with one name, which change places now and then, get a new
/// certificate only once.
fn new_names(now: &[String], wanted: Wanted, chip: Option<&str>, own: bool) -> Option<Vec<String>> {
    let [host, used, default] =
        [wanted.host, wanted.used, wanted.default].map(str::to_ascii_lowercase);
    let local = |n: &str| format!("{n}.local");
    let device: Vec<&str> = [&default[..], chip.unwrap_or_default()]
        .into_iter()
        .chain(
            now.iter()
                .map(String::as_str)
                .filter(|n| has_chip_digits(n)),
        )
        .filter(|n| !n.is_empty())
        .collect();
    let has = |n: &str| now.iter().any(|x| x == n);
    let has_both = |n: &str| has(n) && has(&local(n));
    let for_person = || has_both(&host) && device.iter().all(|n| has_both(n));
    if (used.is_empty() || has(&used)) && (!own || for_person()) {
        return None;
    }
    let same = host.is_empty() || !own && has(&local(&host));
    let mut names = if same { now.to_vec() } else { Vec::new() };
    let mut more: Vec<String> = ALWAYS.map(str::to_owned).to_vec();
    for n in device {
        more.extend([n.to_owned(), local(n)]);
    }
    if !same {
        more.extend([host.clone(), local(&host)]);
    }
    more.push(used);
    // With `gluur` as its name the device has some of them already.
    for n in more {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    (names.len() <= NAMES_MAX).then_some(names)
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
pub fn about(text: &str) -> Option<About> {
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
///
/// Older versions made one with a P-256 key. It stays where it was, so that such a version has its own again when somebody goes back.
fn ours(state: &Path, names: &[String]) -> io::Result<Now> {
    let file = state.join(OURS);
    let read = std::fs::read_to_string;
    let before = || {
        Now::new(
            &(read(state.join(OLD_KEY))? + &read(state.join(OLD))?),
            false,
        )
    };
    match read(file.clone()).and_then(|text| Now::new(&text, false)) {
        Ok(mut now) => {
            now.renewed = before().is_ok();
            return Ok(now);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => crate::log(&format!("{OURS} does not work, so there is a new one: {e}")),
    }
    let made = create(names.to_vec()).and_then(|(cert, key)| {
        let text = key + &cert;
        let now = Now::new(&text, false)?;
        files::save(&file, text.as_bytes())?;
        Ok(now)
    });
    match (made, before()) {
        (Ok(mut now), Ok(old)) => {
            let (new, old) = (&now.fingerprint, old.fingerprint);
            crate::log(&format!(
                "the device made a new certificate with a P-384 key, SHA-256 {new}, in place of {old}"
            ));
            now.renewed = true;
            Ok(now)
        }
        // Better the old one than no page. The next start tries again.
        (Err(e), Ok(old)) => {
            crate::log(&format!(
                "a new certificate cannot be stored, so the old one stays: {e}"
            ));
            Ok(old)
        }
        (made, Err(_)) => made,
    }
}

/// The certificate that new connections get: one from the owner, or the one that we made ourselves at the first start.
pub struct Certificate {
    state: PathBuf,
    names: Vec<String>,
    now: Mutex<Now>,
    /// The last wish of [`Certificate::follow`], for a certificate of ours that is not in use now.
    wish: Mutex<(String, String, String)>,
    /// While an ACME server wants to see it.
    proof: Mutex<Option<Arc<Proof>>>,
}

struct Now {
    tls: Tls,
    fingerprint: String,
    from_owner: bool,
    /// It is from the ACME server of the owner.
    acme: bool,
    /// We made it in place of one with a P-256 key.
    renewed: bool,
    about: Option<About>,
    names: Vec<String>,
    /// See [`alone`].
    alone: Option<Vec<u8>>,
}

impl Now {
    fn new(text: &str, from_owner: bool) -> io::Result<Self> {
        let (tls, fingerprint) = settings(text)?;
        Ok(Now {
            tls,
            fingerprint,
            from_owner,
            acme: false,
            renewed: false,
            about: about(text),
            names: dns_names(text),
            alone: alone(text),
        })
    }

    fn from_acme(text: &str) -> io::Result<Self> {
        let mut now = Now::new(text, true)?;
        now.acme = true;
        Ok(now)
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
        // A file from the owner counts more. It is the newer one: whoever gives one here ends the other way, but gluur.toml brings one too.
        if given.is_some() {
            let _ = acme::forget(state);
        }
        let from_acme = || Now::from_acme(&acme::certificate(state)?).ok();
        let now = match given.or_else(from_acme) {
            Some(g) => g,
            None => ours(state, &names)?,
        };
        Ok(Certificate {
            state: state.to_owned(),
            names,
            now: Mutex::new(now),
            wish: Mutex::default(),
            proof: Mutex::default(),
        })
    }

    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn tls(&self) -> Tls {
        let mut tls = self.now().tls.clone();
        tls.proof = self.proof().clone();
        tls
    }

    fn proof(&self) -> MutexGuard<'_, Option<Arc<Proof>>> {
        self.proof.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows this to an ACME server from now on, or nothing.
    pub fn prove(&self, proof: Option<Proof>) {
        *self.proof() = proof.map(Arc::new);
    }

    /// Whether it is from the ACME server of the owner.
    pub fn is_acme(&self) -> bool {
        self.now().acme
    }

    /// Uses this one, which is stored already. It takes the place of a file that the owner gave.
    pub fn use_acme(&self, text: &str) -> io::Result<()> {
        *self.now() = Now::from_acme(text)?;
        files::remove(&self.state.join(GIVEN))
    }

    /// The one from the ACME server is no longer valid. Then our own one is better: browsers remember it when somebody has accepted it.
    pub fn end_acme(&self) {
        if self.is_acme() {
            crate::log(
                "the certificate from the ACME server has ended, so the device uses its own one",
            );
            if let Err(e) = self.own() {
                crate::log(&format!("that does not work: {e}"));
            }
        }
    }

    /// The fingerprint, and whether it is from the owner.
    pub fn info(&self) -> (String, bool) {
        let now = self.now();
        (now.fingerprint.clone(), now.from_owner)
    }

    pub fn about(&self) -> Option<About> {
        self.now().about.clone()
    }

    /// The certificate itself, without its key, if it is its own root.
    pub fn alone(&self) -> Option<Vec<u8>> {
        self.now().alone.clone()
    }

    /// Whether it took the place of one that an older version made. Whoever trusted that one has to trust this one.
    pub fn renewed(&self) -> bool {
        self.now().renewed
    }

    /// Whether [`Self::follow`] would do something.
    pub fn needs(&self, wanted: Wanted) -> bool {
        let now = self.now();
        let mut wish = self.wish.lock().unwrap_or_else(PoisonError::into_inner);
        let Wanted {
            host,
            used,
            default,
        } = wanted;
        *wish = (host.to_owned(), used.to_owned(), default.to_owned());
        !now.from_owner && new_names(&now.names, wanted, chip_name().as_deref(), false).is_some()
    }

    /// Makes our own certificate new when it is not for `used`, or with `own` not for `host`. One from the owner stays as it is.
    pub fn follow(&self, wanted: Wanted, own: bool) -> io::Result<()> {
        self.needs(wanted);
        let mut now = self.now();
        if !now.from_owner {
            self.with_names(&mut now, wanted, own)?;
        }
        Ok(())
    }

    fn with_names(&self, now: &mut Now, wanted: Wanted, own: bool) -> io::Result<()> {
        let Some(names) = new_names(&now.names, wanted, chip_name().as_deref(), own) else {
            return Ok(());
        };
        let all = names.join(", ");
        let made = create(names).and_then(|(cert, key)| {
            let text = key + &cert;
            let new = Now::new(&text, false)?;
            files::save(&self.state.join(OURS), text.as_bytes())?;
            Ok(new)
        });
        let new = made.inspect_err(|e| {
            crate::log(&format!(
                "a certificate for {all} cannot be stored, so the old one stays: {e}"
            ));
        })?;
        crate::log(&format!(
            "the device made a new certificate for {all}, SHA-256 {}, in place of {}",
            new.fingerprint, now.fingerprint
        ));
        *now = Now {
            renewed: now.renewed,
            ..new
        };
        Ok(())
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
        self.own()?;
        files::remove(&self.state.join(GIVEN))
    }

    fn own(&self) -> io::Result<()> {
        let mut now = ours(&self.state, &self.names)?;
        // The device may have got another name in the meantime. The old certificate is better than none.
        let wish = self.wish.lock().unwrap_or_else(PoisonError::into_inner);
        if !wish.0.is_empty() {
            // Only when it must, so that the owner finds the certificate from before again.
            let used = match &wish.1[..] {
                "" => format!("{}.local", wish.0),
                used => used.to_owned(),
            };
            let wanted = Wanted {
                host: &wish.0,
                used: &used,
                default: &wish.2,
            };
            let _ = self.with_names(&mut now, wanted, false);
        }
        drop(wish);
        *self.now() = now;
        Ok(())
    }
}

/// The key and the certificates from the owner, in one file, so that a power cut cannot leave two that do not fit.
pub const GIVEN: &str = "own-certificate.pem";
/// The key and the certificate that we made.
const OURS: &str = "device-certificate.pem";
/// What older versions made. We only read them.
const OLD: &str = "tls.crt";
const OLD_KEY: &str = "tls.key";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_counts_only_for_what_it_signed() {
        let root = |name: &str| {
            let mut p = rcgen::CertificateParams::new(vec![]).unwrap();
            p.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
            p.distinguished_name = rcgen::DistinguishedName::new();
            p.distinguished_name.push(rcgen::DnType::CommonName, name);
            rcgen::CertifiedIssuer::self_signed(p, rcgen::KeyPair::generate().unwrap()).unwrap()
        };
        let (ours, other) = (root("ours"), root("other"));
        let key = rcgen::KeyPair::generate().unwrap();
        for name in ["kvm.local", "192.0.2.7"] {
            let p = rcgen::CertificateParams::new(vec![name.to_owned()]).unwrap();
            let text = p.signed_by(&key, &ours).unwrap().pem();
            assert!(leads_to(&text, ours.der()), "{name}");
            assert!(!leads_to(&text, other.der()) && !leads_to(&text, b"x"));
        }
        assert!(!leads_to("", ours.der()));
    }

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

    /// Which kind of key it has, from the names of the two curves.
    fn is_p384(text: &str) -> bool {
        let der = CertificateDer::from_pem_slice(text.as_bytes()).unwrap();
        let c = x509_cert::Certificate::from_der(&der).unwrap();
        let key = c.tbs_certificate().subject_public_key_info();
        let curve: x509_cert::der::asn1::ObjectIdentifier = key
            .algorithm
            .parameters
            .as_ref()
            .unwrap()
            .decode_as()
            .unwrap();
        // ecdsa-with-SHA384 and ecdsa-with-SHA256.
        let signed = c.signature_algorithm().oid.to_string();
        match curve.to_string().as_str() {
            "1.3.132.0.34" => {
                assert_eq!(signed, "1.2.840.10045.4.3.3");
                true
            }
            "1.2.840.10045.3.1.7" => {
                assert_eq!(signed, "1.2.840.10045.4.3.2");
                false
            }
            other => panic!("{other}"),
        }
    }

    /// As older versions made it.
    fn p256(name: &str) -> (String, String) {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(vec![name.into()]).unwrap();
        (params.self_signed(&key).unwrap().pem(), key.serialize_pem())
    }

    #[test]
    fn an_older_certificate_of_ours_is_replaced_once_and_kept_for_the_way_back() {
        let dir = std::env::temp_dir().join(format!("gluur-cert-old-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let load = || Certificate::load(&dir, vec!["gluur.local".into()]).unwrap();
        let (cert, key) = p256("gluur.local");
        assert!(!is_p384(&cert));
        std::fs::write(dir.join(OLD), &cert).unwrap();
        std::fs::write(dir.join(OLD_KEY), &key).unwrap();
        let before = settings(&(key.clone() + &cert)).unwrap().1;

        // There is no room for the new one: the old one stays.
        let blocked = dir.join(OURS).with_extension("new");
        std::fs::create_dir(&blocked).unwrap();
        let c = load();
        assert_eq!((c.info(), c.renewed()), ((before.clone(), false), false));
        assert!(!dir.join(OURS).exists());
        std::fs::remove_dir(&blocked).unwrap();

        let c = load();
        let new = c.info();
        assert!(new.0 != before && !new.1 && c.renewed());
        assert!(is_p384(&std::fs::read_to_string(dir.join(OURS)).unwrap()));
        // Only once, and an older version finds what it left there.
        assert_eq!((load().info(), load().renewed()), (new.clone(), true));
        assert_eq!(std::fs::read_to_string(dir.join(OLD)).unwrap(), cert);
        assert_eq!(std::fs::read_to_string(dir.join(OLD_KEY)).unwrap(), key);

        // One from the owner stays as it is, also with P-256.
        let (cert, key) = p256("kvm.example.org");
        assert!(c.replace(&(key + &cert)).unwrap());
        let theirs = c.info();
        assert!(theirs.1 && !c.renewed());
        assert_eq!((load().info(), load().renewed()), (theirs, false));
        c.reset().unwrap();
        assert_eq!((c.info(), c.renewed()), (new.clone(), true));

        // Damaged: there is another one, and still not the old one.
        std::fs::write(dir.join(OURS), "x").unwrap();
        let other = load().info().0;
        assert!(other != new.0 && other != before);
        assert_eq!(load().info().0, other);
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn list(l: &[&str]) -> Vec<String> {
        l.iter().map(|n| n.to_string()).collect()
    }

    fn want<'a>(host: &'a str, used: &'a str) -> Wanted<'a> {
        Wanted {
            host,
            used,
            default: "",
        }
    }

    #[test]
    fn new_names_are_needed_only_for_another_name() {
        let new = |now: &[String], host: &str, used: &str, own| {
            new_names(now, want(host, used), None, own)
        };
        let first = list(&["gluur.local", "gluur-1a", "gluur-1a.local"]);
        for used in ["", "gluur.local", "gluur-1a.local", "GLUUR.local"] {
            assert_eq!(new(&first, "gluur-1a", used, true), None, "{used}");
        }
        // Somebody else has the name. Then both are in it, so the way back needs no other one.
        let two = new(&first, "gluur-1a", "gluur-2.local", false).unwrap();
        assert_eq!(two[..3], first[..]);
        assert_eq!(two[3..], ["gluur", "gluur-2.local"]);
        assert_eq!(new(&two, "gluur-1a", "gluur.local", false), None);
        // A new name leaves nothing of the old one.
        let kvm = new(&two, "KVM-1", "kvm-2.local", true).unwrap();
        let names = [
            "gluur.local",
            "gluur",
            "kvm-1",
            "kvm-1.local",
            "kvm-2.local",
        ];
        assert_eq!(kvm, names);
        assert_eq!(new(&two, "kvm-1", "", false), None);
        assert_eq!(new(&two, "kvm-1", "", true).unwrap().len(), 4);
        // Back to the name that every certificate has: only a person makes a new one, and then the chosen name is gone.
        assert_eq!(new(&kvm, "gluur", "gluur.local", false), None);
        let back = new(&kvm, "gluur", "gluur-2.local", true).unwrap();
        assert_eq!(back, ["gluur.local", "gluur", "gluur-2.local"]);
        assert_eq!(new(&back, "gluur", "gluur.local", true), None);
        // It ends when somebody takes one after the other.
        let mut now = first;
        for n in 2..100 {
            let used = format!("gluur-{n}.local");
            now = new(&now, "gluur-1a", &used, false).unwrap_or(now);
        }
        assert_eq!(now.len(), NAMES_MAX);
        let next = new(&now, "kvm", "kvm.local", false).unwrap();
        assert_eq!(next, ["gluur.local", "gluur", "kvm", "kvm.local"]);
    }

    #[test]
    fn the_name_with_the_digits_of_the_chip_stays() {
        let chip = ["gluur-1a2b", "gluur-1a2b.local"];
        let all = |n: &[String]| chip.iter().all(|c| n.iter().any(|n| n == c));
        // It comes from the system's host name, or as the default.
        let old = list(&["gluur.local"]);
        let kvm = new_names(&old, want("kvm", "kvm.local"), Some("gluur-1a2b"), true).unwrap();
        assert!(all(&kvm), "{kvm:?}");
        // While a name is chosen, the host name is that one. The certificate still knows.
        let desk = new_names(&kvm, want("desk", "desk.local"), None, true).unwrap();
        assert!(all(&desk) && !desk.iter().any(|n| n == "kvm"), "{desk:?}");
        // Clearing the name: all names are there, so browsers keep their exception.
        let cleared = want("gluur", "gluur.local");
        assert_eq!(new_names(&desk, cleared, None, true), None);
        let default = Wanted {
            host: "kvm",
            used: "kvm.local",
            default: "gluur-1a2b",
        };
        assert!(all(&new_names(&old, default, None, true).unwrap()));
        // A certificate that has lost it gets it back when a person clears the name.
        let lost = list(&["gluur.local", "gluur", "kvm", "kvm.local"]);
        assert!(all(
            &new_names(&lost, cleared, Some("gluur-1a2b"), true).unwrap()
        ));
        assert_eq!(new_names(&lost, cleared, Some("gluur-1a2b"), false), None);
        for other in ["gluur-2", "gluur-10", "gluur-desk", "kvm-1a2b", "gluur-"] {
            assert!(!has_chip_digits(other), "{other}");
        }
    }

    #[test]
    fn choosing_and_clearing_a_name_keeps_the_chips_name_over_a_restart() {
        let dir = std::env::temp_dir().join(format!("gluur-cert-chip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = list(&["gluur.local", "gluur", "gluur-1a2b", "gluur-1a2b.local"]);
        let load = || Certificate::load(&dir, first.clone()).unwrap();
        let names = |c: &Certificate| c.about().unwrap().names;
        load().follow(want("kvm", "kvm.local"), true).unwrap();
        let c = load();
        let chosen = ["gluur.local", "gluur", "gluur-1a2b", "gluur-1a2b.local"];
        assert_eq!(names(&c)[..4], chosen);
        assert_eq!(names(&c)[4..], ["kvm", "kvm.local"]);
        // Clearing it and restarting: all names are there, so there is no new one.
        let info = c.info();
        c.follow(want("gluur", "gluur.local"), true).unwrap();
        assert_eq!(c.info(), info);
        let c = load();
        c.follow(want("gluur", "gluur.local"), true).unwrap();
        assert_eq!(c.info(), info);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn our_certificate_follows_the_name_and_the_one_of_the_owner_stays() {
        let dir = std::env::temp_dir().join(format!("gluur-cert-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = vec!["gluur.local".into(), "a".into(), "a.local".into()];
        let load = || Certificate::load(&dir, first.clone()).unwrap();
        let names = |c: &Certificate| c.about().unwrap().names;
        let c = load();
        let before = c.info();
        assert!(!c.needs(want("a", "gluur.local")) && c.needs(want("a", "gluur-2.local")));
        // There is no room: the old one stays.
        let blocked = dir.join(OURS).with_extension("new");
        std::fs::create_dir(&blocked).unwrap();
        assert!(c.follow(want("kvm", "kvm.local"), true).is_err());
        assert_eq!((c.info(), load().info()), (before.clone(), before.clone()));
        std::fs::remove_dir(&blocked).unwrap();
        c.follow(want("kvm", "kvm.local"), true).unwrap();
        assert_eq!(names(&c), ["gluur.local", "gluur", "kvm", "kvm.local"]);
        assert!(c.info() != before && load().info() == c.info());
        assert!(is_p384(&std::fs::read_to_string(dir.join(OURS)).unwrap()));

        // The name changes while one of the owner is in use. Without that one, ours has the new name.
        let (cert, key) = create(vec!["kvm.example.org".into()]).unwrap();
        assert!(c.replace(&(cert + &key)).unwrap());
        let theirs = c.info();
        assert!(!c.needs(want("b", "b.local")));
        c.follow(want("b", "b.local"), true).unwrap();
        assert_eq!((c.info(), load().info()), (theirs.clone(), theirs));
        c.reset().unwrap();
        assert_eq!(names(&c), ["gluur.local", "gluur", "b", "b.local"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_new_device_has_nothing_to_replace() {
        let dir = std::env::temp_dir().join(format!("gluur-cert-new-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = Certificate::load(&dir, vec!["gluur.local".into()]).unwrap();
        assert!(!c.renewed() && is_p384(&std::fs::read_to_string(dir.join(OURS)).unwrap()));
        assert!(!dir.join(OLD).exists() && !dir.join(OLD_KEY).exists());
        std::fs::remove_dir_all(dir).unwrap();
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
