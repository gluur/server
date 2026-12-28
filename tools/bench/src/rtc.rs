//! The cost of WebRTC sending in `str0m`: two peers in memory, only the sender is timed.

use std::cell::Cell;
use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::change::SdpAnswer;
use str0m::crypto::{
    Aes128CmSha1_80Cipher, CryptoError, CryptoProvider, Sha1HmacProvider, SrtpProvider,
    SupportedAeadAes128Gcm, SupportedAeadAes256Gcm, SupportedAes128CmSha1_80,
};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive, Transmit};
use str0m::{Candidate, Event, Input, Output, Rtc};

use crate::{Result, mb_per_s};

const TIME: Duration = Duration::from_millis(2500);

struct Peer {
    rtc: Rtc,
    mid: Option<Mid>,
    /// Bytes of video received.
    got: usize,
    /// Time spent in this peer.
    spent: Duration,
}

impl Peer {
    fn new(provider: CryptoProvider, addr: SocketAddr, now: Instant) -> Result<Self> {
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .set_crypto_provider(Arc::new(provider))
            .build(now);
        rtc.add_local_candidate(Candidate::host(addr, "udp")?);
        Ok(Peer {
            rtc,
            mid: None,
            got: 0,
            spent: Duration::ZERO,
        })
    }

    fn drain(&mut self, out: &mut Vec<Transmit>) -> Result<Instant> {
        loop {
            match self.rtc.poll_output()? {
                Output::Timeout(t) => return Ok(t),
                Output::Transmit(t) => out.push(t),
                Output::Event(Event::MediaAdded(m)) => self.mid = Some(m.mid),
                Output::Event(Event::MediaData(d)) => self.got += d.data.len(),
                Output::Event(_) => {}
            }
        }
    }

    fn input(
        &mut self,
        now: Instant,
        packets: &[Transmit],
        out: &mut Vec<Transmit>,
    ) -> Result<Instant> {
        let start = Instant::now();
        self.rtc.handle_input(Input::Timeout(now))?;
        let mut next = self.drain(out)?;
        for p in packets {
            let r = Receive::new(Protocol::Udp, p.source, p.destination, &p.contents)?;
            self.rtc.handle_input(Input::Receive(now, r))?;
            next = self.drain(out)?;
        }
        self.spent += start.elapsed();
        Ok(next)
    }
}

/// A picture with one large slice and no start codes in it.
fn picture(len: usize) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 1, 0x65];
    v.extend((0..len).map(|i| (i % 251) as u8 | 1));
    v
}

fn case(name: &str, provider: CryptoProvider, size: usize) -> Result<()> {
    let mut now = Instant::now();
    let mut sender = Peer::new(provider.clone(), "10.0.0.1:1000".parse()?, now)?;
    let mut viewer = Peer::new(provider, "10.0.0.2:2000".parse()?, now)?;

    let mut change = viewer.rtc.sdp_api();
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().ok_or("no offer")?;
    let answer: SdpAnswer = sender.rtc.sdp_api().accept_offer(offer)?;
    viewer.rtc.sdp_api().accept_answer(pending, answer)?;

    let (mut to_viewer, mut to_sender) = (Vec::new(), Vec::new());
    for _ in 0..500 {
        now += Duration::from_millis(5);
        let packets = std::mem::take(&mut to_sender);
        sender.input(now, &packets, &mut to_viewer)?;
        let packets = std::mem::take(&mut to_viewer);
        viewer.input(now, &packets, &mut to_sender)?;
        if sender.rtc.is_connected() && viewer.rtc.is_connected() {
            break;
        }
    }
    if !sender.rtc.is_connected() || !viewer.rtc.is_connected() {
        return Err("the two peers did not connect".into());
    }
    println!(
        "rtc {name}: to connect, {:.1} ms of the sender",
        sender.spent.as_secs_f64() * 1e3
    );
    let mid = sender.mid.ok_or("no video in the session")?;
    let pt = sender
        .rtc
        .writer(mid)
        .ok_or("cannot send")?
        .payload_params()
        .find(|p| p.spec().codec == Codec::H264 && p.spec().format.packetization_mode == Some(1))
        .ok_or("no H.264")?
        .pt();

    let data = picture(size);
    sender.spent = Duration::ZERO;
    let (mut pictures, mut packets) = (0u32, 0usize);
    let start = Instant::now();
    while start.elapsed() < TIME {
        now += Duration::from_micros(16_667);
        let begin = Instant::now();
        sender.rtc.handle_input(Input::Timeout(now))?;
        sender.drain(&mut to_viewer)?;
        sender.rtc.writer(mid).ok_or("cannot send")?.write(
            pt,
            now,
            MediaTime::from_90khz(u64::from(pictures) * 1500),
            data.clone(),
        )?;
        sender.drain(&mut to_viewer)?;
        sender.spent += begin.elapsed();
        pictures += 1;
        packets += to_viewer.len();
        let p = std::mem::take(&mut to_viewer);
        viewer.input(now, &p, &mut to_sender)?;
        let p = std::mem::take(&mut to_sender);
        sender.input(now, &p, &mut to_viewer)?;
    }
    // The last picture may still wait for the first packet of the next one.
    if viewer.got + 2 * data.len() < pictures as usize * data.len() {
        return Err(format!(
            "{name}: only {} of {} bytes arrived",
            viewer.got,
            pictures as usize * data.len()
        )
        .into());
    }
    println!(
        "rtc {name}, {} kB pictures: {:.3} ms per packet, {:.0} pictures/s, {:.1} MB/s ({:.0} packets per picture)",
        size / 1000,
        sender.spent.as_secs_f64() * 1e3 / packets as f64,
        f64::from(pictures) / sender.spent.as_secs_f64(),
        mb_per_s(pictures as usize * size, sender.spent),
        packets as f64 / f64::from(pictures)
    );
    Ok(())
}

pub fn run() -> Result<()> {
    let software = gluur_rtc::crypto::software_provider();
    case("software AES-CTR/SHA-1", software.clone(), 40_000)?;
    case("software AES-CTR/SHA-1", software.clone(), 8_000)?;
    // What is left for the processor when an engine protects the packets.
    let none = CryptoProvider {
        srtp_provider: &Nothing,
        sha1_hmac_provider: &Nothing,
        ..software
    };
    case("without packet crypto (test only)", none, 40_000)
}

thread_local! {
    /// Set between the encryption and the authentication of one packet.
    static IN_PACKET: Cell<bool> = const { Cell::new(false) };
}

/// Copies packets instead of protecting them. Only for this measurement.
struct Nothing;

impl fmt::Debug for Nothing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Nothing")
    }
}

impl Sha1HmacProvider for Nothing {
    fn sha1_hmac(&self, key: &[u8], payloads: &[&[u8]]) -> [u8; 20] {
        // Receiving checks the tag before it decrypts, so recognize our own zero tags there by the shape of the call:
        // SRTP passes the packet and a 4-byte counter, STUN never does.
        let srtp = payloads.last().is_some_and(|p| p.len() == 4) || IN_PACKET.take();
        if srtp {
            return [0; 20];
        }
        gluur_rtc::crypto::software_provider()
            .sha1_hmac_provider
            .sha1_hmac(key, payloads)
    }
}

impl SrtpProvider for Nothing {
    fn aes_128_cm_sha1_80(&self) -> &'static dyn SupportedAes128CmSha1_80 {
        &Nothing
    }
    fn aead_aes_128_gcm(&self) -> &'static dyn SupportedAeadAes128Gcm {
        gluur_rtc::crypto::software_provider()
            .srtp_provider
            .aead_aes_128_gcm()
    }
    fn aead_aes_256_gcm(&self) -> &'static dyn SupportedAeadAes256Gcm {
        gluur_rtc::crypto::software_provider()
            .srtp_provider
            .aead_aes_256_gcm()
    }
    fn srtp_aes_128_ecb_round(&self, key: &[u8], input: &[u8], output: &mut [u8]) {
        gluur_rtc::crypto::software_provider()
            .srtp_provider
            .srtp_aes_128_ecb_round(key, input, output);
    }
    fn srtp_aes_256_ecb_round(&self, _: &[u8], _: &[u8], _: &mut [u8]) {}
}

impl SupportedAes128CmSha1_80 for Nothing {
    fn create_cipher(&self, _: [u8; 16], _: bool) -> Box<dyn Aes128CmSha1_80Cipher> {
        Box::new(Nothing)
    }
}

impl Aes128CmSha1_80Cipher for Nothing {
    fn encrypt(
        &mut self,
        _: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> std::result::Result<(), CryptoError> {
        output[..input.len()].copy_from_slice(input);
        IN_PACKET.set(true);
        Ok(())
    }
    fn decrypt(
        &mut self,
        _: &[u8; 16],
        input: &[u8],
        output: &mut [u8],
    ) -> std::result::Result<(), CryptoError> {
        output[..input.len()].copy_from_slice(input);
        Ok(())
    }
}
