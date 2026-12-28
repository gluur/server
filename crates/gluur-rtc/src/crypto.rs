//! The crypto provider for `str0m`: RustCrypto in software, without any C library.
//!
//! Only one SRTP profile is offered, AES-128 in counter mode with HMAC-SHA1-80. Every WebRTC browser must support it
//! (RFC 8827), it is the only one the SG2002 crypto engine can do, and it is faster in software than AES-GCM on chips without
//! instructions for it.
//!
//! [`deferred_provider`] leaves outgoing video packets as they are and notes what is needed to protect them. The viewer protects them
//! just before they are sent, several at a time, so that a crypto engine can do it.

use std::cell::RefCell;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use aes::Aes128;
use aes::cipher::{BlockCipherEncrypt, KeyInit};
use ctr::CtrCore;
use ctr::cipher::{InnerIvInit, StreamCipher, StreamCipherCoreWrapper};
use ctr::flavors::Ctr128BE;
use gluur_core::board::{PacketKeys, PlainPacket};
use hmac::{Hmac, Mac};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use str0m::crypto::dtls::{
    DtlsCert, DtlsImplError, DtlsInstance, DtlsOutput, DtlsProvider, DtlsVersion, ProtocolVersion,
    SrtpProfile,
};
use str0m::crypto::{
    AeadAes128GcmCipher, AeadAes256GcmCipher, Aes128CmSha1_80Cipher, CryptoError, CryptoProvider,
    Sha1HmacProvider, Sha1Provider, Sha256Provider, SrtpProvider, SupportedAeadAes128Gcm,
    SupportedAeadAes256Gcm, SupportedAes128CmSha1_80,
};

/// The SRTP profiles we offer and accept.
const PROFILES: &[SrtpProfile] = &[SrtpProfile::AES128_CM_SHA1_80];

/// All of it in software.
pub fn software_provider() -> CryptoProvider {
    CryptoProvider {
        srtp_provider: &Srtp,
        sha1_hmac_provider: &Hashes,
        sha1_provider: &Hashes,
        sha256_provider: &Hashes,
        dtls_provider: &Dtls,
    }
}

/// Like [`software_provider`], but the caller must take [`take_open`] after every packet that comes out, and protect it.
pub fn deferred_provider() -> CryptoProvider {
    CryptoProvider {
        srtp_provider: &DeferredSrtp,
        sha1_hmac_provider: &DeferredHashes,
        ..software_provider()
    }
}

/// What is needed to protect a packet.
pub struct Open {
    pub keys: PacketKeys,
    pub header: usize,
    pub rollover: u32,
    pub counter: [u8; 16],
    /// Without the tag.
    pub length: usize,
}

/// An encryption that was asked for and whose tag was not asked for yet.
struct Begun {
    cipher: [u8; 16],
    counter: [u8; 16],
    length: usize,
    /// It was left out.
    deferred: bool,
    /// Belongs to the cipher.
    video: Arc<AtomicBool>,
}

#[derive(Default)]
struct Notes {
    begun: Option<Begun>,
    open: Vec<Open>,
    /// Something was left out that we cannot repair.
    broken: bool,
}

thread_local! {
    static NOTES: RefCell<Notes> = RefCell::default();
}

/// Something was not protected, and it is unknown how to do that. Nothing may be sent.
#[derive(Debug, PartialEq, Eq)]
pub struct Broken;

/// What has to be done for the packet that just came out, if it is not protected yet.
pub fn take_open(length: usize) -> Result<Option<Open>, Broken> {
    let mut notes = NOTES.take();
    if notes.broken || notes.begun.is_some_and(|b| b.deferred) || notes.open.len() > 1 {
        return Err(Broken);
    }
    let open = notes.open.pop();
    if open
        .as_ref()
        .is_some_and(|o| o.length + PlainPacket::TAG != length)
    {
        return Err(Broken);
    }
    Ok(open)
}

/// Protects a packet in software.
pub fn protect(keys: &PacketKeys, p: &mut PlainPacket<'_>) {
    let end = p.data.len() - PlainPacket::TAG;
    let (data, tag) = p.data.split_at_mut(end);
    let core =
        CtrCore::<_, Ctr128BE>::inner_iv_init(Aes128::new(&keys.cipher.into()), &p.counter.into());
    StreamCipherCoreWrapper::from_core(core).apply_keystream(&mut data[p.header..]);
    let sum = Hashes.sha1_hmac(&keys.auth, &[data, &p.rollover.to_be_bytes()]);
    tag.copy_from_slice(&sum[..PlainPacket::TAG]);
}

#[derive(Debug)]
struct DeferredSrtp;

impl SrtpProvider for DeferredSrtp {
    fn aes_128_cm_sha1_80(&self) -> &'static dyn SupportedAes128CmSha1_80 {
        &DeferredSrtp
    }
    fn aead_aes_128_gcm(&self) -> &'static dyn SupportedAeadAes128Gcm {
        &NoGcm
    }
    fn aead_aes_256_gcm(&self) -> &'static dyn SupportedAeadAes256Gcm {
        &NoGcm
    }
    fn srtp_aes_128_ecb_round(&self, key: &[u8], input: &[u8], output: &mut [u8]) {
        Srtp.srtp_aes_128_ecb_round(key, input, output);
    }
    fn srtp_aes_256_ecb_round(&self, key: &[u8], input: &[u8], output: &mut [u8]) {
        Srtp.srtp_aes_256_ecb_round(key, input, output);
    }
}

impl SupportedAes128CmSha1_80 for DeferredSrtp {
    fn create_cipher(&self, key: [u8; 16], encrypt: bool) -> Box<dyn Aes128CmSha1_80Cipher> {
        if !encrypt {
            return Srtp.create_cipher(key, encrypt);
        }
        Box::new(DeferredCtr {
            key,
            cipher: Ctr(Aes128::new(&key.into())),
            video: Arc::default(),
        })
    }
}

/// One cipher is for video and one for control messages, and nothing tells it which one it is. So the first packet is always
/// encrypted here, and its header, which comes with the request for the tag, tells what the cipher is for.
struct DeferredCtr {
    key: [u8; 16],
    cipher: Ctr,
    video: Arc<AtomicBool>,
}

impl fmt::Debug for DeferredCtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("DeferredCtr")
    }
}

impl Aes128CmSha1_80Cipher for DeferredCtr {
    fn encrypt(
        &mut self,
        iv: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<(), CryptoError> {
        let deferred = self.video.load(Ordering::Relaxed);
        NOTES.with_borrow_mut(|n| {
            let before = n.begun.replace(Begun {
                cipher: self.key,
                counter: *iv,
                length: input.len(),
                deferred,
                video: self.video.clone(),
            });
            n.broken |= before.is_some_and(|b| b.deferred);
        });
        if deferred {
            output[..input.len()].copy_from_slice(input);
            return Ok(());
        }
        self.cipher.encrypt(iv, input, output)
    }
    fn decrypt(
        &mut self,
        iv: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<(), CryptoError> {
        self.cipher.decrypt(iv, input, output)
    }
}

#[derive(Debug)]
struct DeferredHashes;

impl Sha1HmacProvider for DeferredHashes {
    fn sha1_hmac(&self, key: &[u8], payloads: &[&[u8]]) -> [u8; 20] {
        let Some(begun) = NOTES.with_borrow_mut(|n| n.begun.take()) else {
            return Hashes.sha1_hmac(key, payloads);
        };
        // For video: the packet, and how often the sequence number started again.
        let video = match payloads {
            [packet, rollover] if packet.len() >= 12 + begun.length => {
                let is_video = packet[0] >> 6 == 2 && !(64..96).contains(&(packet[1] & 0x7f));
                let rollover = <[u8; 4]>::try_from(*rollover).ok();
                rollover.filter(|_| is_video).map(|r| (packet.len(), r))
            }
            _ => None,
        };
        if !begun.deferred {
            begun.video.store(video.is_some(), Ordering::Relaxed);
            return Hashes.sha1_hmac(key, payloads);
        }
        NOTES.with_borrow_mut(|n| match (video, key.try_into()) {
            (Some((length, rollover)), Ok(auth)) => n.open.push(Open {
                keys: PacketKeys {
                    cipher: begun.cipher,
                    auth,
                },
                header: length - begun.length,
                rollover: u32::from_be_bytes(rollover),
                counter: begun.counter,
                length,
            }),
            _ => n.broken = true,
        });
        [0; 20]
    }
}

#[derive(Debug)]
struct Hashes;

impl Sha1Provider for Hashes {
    fn sha1(&self, data: &[u8]) -> [u8; 20] {
        Sha1::digest(data).into()
    }
}

impl Sha256Provider for Hashes {
    fn sha256(&self, data: &[u8]) -> [u8; 32] {
        Sha256::digest(data).into()
    }
}

impl Sha1HmacProvider for Hashes {
    fn sha1_hmac(&self, key: &[u8], payloads: &[&[u8]]) -> [u8; 20] {
        let mut mac =
            <Hmac<Sha1> as KeyInit>::new_from_slice(key).expect("HMAC takes a key of any length");
        for p in payloads {
            mac.update(p);
        }
        mac.finalize().into_bytes().into()
    }
}

#[derive(Debug)]
struct Srtp;

impl SrtpProvider for Srtp {
    fn aes_128_cm_sha1_80(&self) -> &'static dyn SupportedAes128CmSha1_80 {
        &Srtp
    }
    fn aead_aes_128_gcm(&self) -> &'static dyn SupportedAeadAes128Gcm {
        &NoGcm
    }
    fn aead_aes_256_gcm(&self) -> &'static dyn SupportedAeadAes256Gcm {
        &NoGcm
    }
    fn srtp_aes_128_ecb_round(&self, key: &[u8], input: &[u8], output: &mut [u8]) {
        let aes = Aes128::new_from_slice(key).expect("a 16-byte key");
        let mut block = [0u8; 16];
        block.copy_from_slice(&input[..16]);
        let mut block = block.into();
        aes.encrypt_block(&mut block);
        output[..16].copy_from_slice(&block);
    }
    fn srtp_aes_256_ecb_round(&self, _: &[u8], _: &[u8], _: &mut [u8]) {
        unreachable!("AES-256 is never negotiated");
    }
}

impl SupportedAes128CmSha1_80 for Srtp {
    fn create_cipher(&self, key: [u8; 16], _encrypt: bool) -> Box<dyn Aes128CmSha1_80Cipher> {
        Box::new(Ctr(Aes128::new(&key.into())))
    }
}

/// Keeps the expanded key, so that it is not computed again for each packet.
struct Ctr(Aes128);

impl fmt::Debug for Ctr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ctr")
    }
}

impl Aes128CmSha1_80Cipher for Ctr {
    fn encrypt(
        &mut self,
        iv: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<(), CryptoError> {
        let output = &mut output[..input.len()];
        output.copy_from_slice(input);
        let core = CtrCore::<_, Ctr128BE>::inner_iv_init(self.0.clone(), &(*iv).into());
        StreamCipherCoreWrapper::from_core(core).apply_keystream(output);
        Ok(())
    }
    fn decrypt(
        &mut self,
        iv: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> Result<(), CryptoError> {
        self.encrypt(iv, input, output)
    }
}

/// `str0m` wants something for GCM. It is not in [`PROFILES`], so it is never used.
#[derive(Debug)]
struct NoGcm;

fn no_gcm<T>() -> Result<T, CryptoError> {
    Err(CryptoError::Other("AES-GCM is not supported".into()))
}

impl SupportedAeadAes128Gcm for NoGcm {
    fn create_cipher(&self, _: [u8; 16], _: bool) -> Box<dyn AeadAes128GcmCipher> {
        Box::new(NoGcm)
    }
}
impl SupportedAeadAes256Gcm for NoGcm {
    fn create_cipher(&self, _: [u8; 32], _: bool) -> Box<dyn AeadAes256GcmCipher> {
        Box::new(NoGcm)
    }
}
impl AeadAes128GcmCipher for NoGcm {
    fn encrypt(
        &mut self,
        _: &[u8; 12],
        _: &[u8],
        _: &[u8],
        _: &mut [u8],
    ) -> Result<(), CryptoError> {
        no_gcm()
    }
    fn decrypt(
        &mut self,
        _: &[u8; 12],
        _: &[&[u8]],
        _: &[u8],
        _: &mut [u8],
    ) -> Result<usize, CryptoError> {
        no_gcm()
    }
}
impl AeadAes256GcmCipher for NoGcm {
    fn encrypt(
        &mut self,
        _: &[u8; 12],
        _: &[u8],
        _: &[u8],
        _: &mut [u8],
    ) -> Result<(), CryptoError> {
        no_gcm()
    }
    fn decrypt(
        &mut self,
        _: &[u8; 12],
        _: &[&[u8]],
        _: &[u8],
        _: &mut [u8],
    ) -> Result<usize, CryptoError> {
        no_gcm()
    }
}

#[derive(Debug)]
struct Dtls;

impl DtlsProvider for Dtls {
    fn generate_certificate(&self) -> Option<DtlsCert> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384).ok()?;
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).ok()?;
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "gluur");
        let cert = params.self_signed(&key).ok()?;
        Some(DtlsCert {
            certificate: cert.der().to_vec(),
            private_key: key.serialize_der(),
        })
    }

    fn new_dtls(
        &self,
        cert: &DtlsCert,
        now: Instant,
        version: DtlsVersion,
        mtu: Option<usize>,
    ) -> Result<Box<dyn DtlsInstance>, CryptoError> {
        // ICE already proves that the other side is reachable, so the DTLS cookie adds nothing.
        let mut config = dimpl::Config::builder()
            .use_server_cookie(false)
            .srtp_profiles(PROFILES);
        if let Some(mtu) = mtu {
            config = config.mtu(mtu);
        }
        let config = Arc::new(
            config
                .build()
                .map_err(|e| CryptoError::Other(format!("DTLS configuration: {e}")))?,
        );
        let cert = cert.clone();
        let dtls = match version {
            DtlsVersion::Dtls12 => dimpl::Dtls::new_12(config, cert, now),
            DtlsVersion::Dtls13 => dimpl::Dtls::new_13(config, cert, now),
            _ => dimpl::Dtls::new_auto(config, cert, now),
        };
        Ok(Box::new(Instance(dtls)))
    }
}

struct Instance(dimpl::Dtls);

impl fmt::Debug for Instance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Dtls")
    }
}

impl DtlsInstance for Instance {
    fn set_active(&mut self, active: bool) {
        self.0.set_active(active);
    }
    fn handle_packet(&mut self, packet: &[u8]) -> Result<(), DtlsImplError> {
        self.0.handle_packet(packet)
    }
    fn poll_output<'a>(&mut self, buf: &'a mut [u8]) -> DtlsOutput<'a> {
        self.0.poll_output(buf)
    }
    fn handle_timeout(&mut self, now: Instant) -> Result<(), DtlsImplError> {
        self.0.handle_timeout(now)
    }
    fn send_application_data(&mut self, data: &[u8]) -> Result<usize, DtlsImplError> {
        self.0.send_application_data(data)
    }
    fn is_active(&self) -> bool {
        self.0.is_active()
    }
    fn protocol_version(&self) -> Option<ProtocolVersion> {
        self.0.protocol_version()
    }
    fn is_closing(&self) -> bool {
        self.0.is_closing()
    }
    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
    fn close(&mut self) -> Result<(), DtlsImplError> {
        self.0.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The two sides of a DTLS connection, until both are done. Returns what the client saw as the certificate of the server.
    fn shake_hands(version: DtlsVersion, certs: [&DtlsCert; 2]) -> Vec<u8> {
        let mut now = Instant::now();
        let mut sides = certs.map(|c| Dtls.new_dtls(c, now, version, None).unwrap());
        sides[0].set_active(true);
        let (mut waiting, mut done) = ([Vec::new(), Vec::new()], [false; 2]);
        let (mut seen, mut keys) = (Vec::new(), Vec::new());
        for _ in 0..50 {
            for i in 0..2 {
                // It needs to know the time first.
                sides[i].handle_timeout(now).unwrap();
                for packet in std::mem::take(&mut waiting[i]) {
                    let packet: Vec<u8> = packet;
                    sides[i].handle_packet(&packet).unwrap();
                }
                let mut buf = vec![0; 4000];
                loop {
                    match sides[i].poll_output(&mut buf) {
                        DtlsOutput::Packet(p) => waiting[1 - i].push(p.to_vec()),
                        DtlsOutput::Connected => done[i] = true,
                        DtlsOutput::PeerCert(c) if i == 0 => seen = c.to_vec(),
                        DtlsOutput::KeyingMaterial(k, p) => {
                            assert_eq!(p, SrtpProfile::AES128_CM_SHA1_80);
                            keys.push(k.to_vec());
                        }
                        DtlsOutput::Timeout(_) => break,
                        _ => {}
                    }
                }
            }
            if done == [true; 2] && keys.len() == 2 {
                assert_eq!(keys[0], keys[1]);
                return seen;
            }
            now += std::time::Duration::from_millis(20);
        }
        panic!("{version:?}: {done:?}");
    }

    /// In both versions, also with a side that has a P-256 key, such as Chromium and Firefox make.
    #[test]
    fn our_certificate_has_a_p384_key_and_works() {
        let ours = Dtls.generate_certificate().unwrap();
        // The names of the curve secp384r1 and of ecdsa-with-SHA384.
        for name in [&hex("06052B81040022")[..], &hex("06082A8648CE3D040303")] {
            assert!(ours.certificate.windows(name.len()).any(|w| w == name));
        }
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        let browser = DtlsCert {
            certificate: params.self_signed(&key).unwrap().der().to_vec(),
            private_key: key.serialize_der(),
        };
        for version in [DtlsVersion::Dtls12, DtlsVersion::Dtls13] {
            assert_eq!(shake_hands(version, [&browser, &ours]), ours.certificate);
            assert_eq!(shake_hands(version, [&ours, &browser]), browser.certificate);
        }
    }

    /// RFC 3711, appendix B.2.
    #[test]
    fn counter_mode_matches_the_srtp_vectors() {
        let key: [u8; 16] = hex("2B7E151628AED2A6ABF7158809CF4F3C").try_into().unwrap();
        let iv: [u8; 16] = hex("F0F1F2F3F4F5F6F7F8F9FAFBFCFD0000").try_into().unwrap();
        let mut out = [0u8; 48];
        Srtp.create_cipher(key, true)
            .encrypt(&iv, &[0; 48], &mut out)
            .unwrap();
        assert_eq!(
            out.to_vec(),
            hex(
                "E03EAD0935C95E80E166B16DD92B4EB4D23513162B02D0F72A43A2FE4A5F97AB41E95B3BB0A2E8DD477901E4FCA894C0"
            )
        );
    }

    /// RFC 3711, appendix B.3: the first block of the session cipher key.
    #[test]
    fn key_derivation_round_matches_the_srtp_vectors() {
        let key = hex("E1F97A0D3E018BE0D64FA32C06DE4139");
        let x = hex("0EC675AD498AFEEBB6960B3AABE60000");
        let mut out = [0u8; 16];
        Srtp.srtp_aes_128_ecb_round(&key, &x, &mut out);
        assert_eq!(out.to_vec(), hex("C61E7A93744F39EE10734AFE3FF7A087"));
    }

    /// RFC 2202, test case 2, given in two pieces.
    #[test]
    fn hmac_matches_the_rfc_vector() {
        assert_eq!(
            Hashes
                .sha1_hmac(b"Jefe", &[b"what do ya want ", b"for nothing?"])
                .to_vec(),
            hex("effcdf6ae5eb2fa2d27416d5f184df9c259a7c79")
        );
    }
}
