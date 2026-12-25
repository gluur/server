//! AES-128-CTR and HMAC-SHA1-80 on one packet, in software.

use std::hint::black_box;
use std::time::Duration;

use crate::{Result, mb_per_s, repeat};

const PAYLOAD: usize = 1150;
const TIME: Duration = Duration::from_millis(1000);

pub fn run() -> Result<()> {
    let provider = gluur_rtc::crypto::software_provider();
    let mut cipher = provider
        .srtp_provider
        .aes_128_cm_sha1_80()
        .create_cipher([7; 16], true);
    let mac = provider.sha1_hmac_provider;
    let plain = vec![0x5a; PAYLOAD];
    let mut packet = vec![0u8; PAYLOAD + 32];
    let iv = [3; 16];

    let mut line = |what: &str, aes: bool, sha: bool| -> Result<()> {
        let (n, t) = repeat(TIME, || {
            for _ in 0..16 {
                if aes {
                    cipher
                        .encrypt(&iv, &plain, &mut packet[12..])
                        .map_err(|e| e.to_string())?;
                }
                if sha {
                    let tag = mac.sha1_hmac(&[9; 20], &[&packet[..12 + PAYLOAD], &[0; 4]]);
                    packet[12 + PAYLOAD..][..10].copy_from_slice(&tag[..10]);
                }
                black_box(&packet);
            }
            Ok(())
        })?;
        let n = n as usize * 16;
        println!(
            "srtp {what}: {:.3} ms per {PAYLOAD}-byte packet, {:.1} MB/s",
            t.as_secs_f64() * 1e3 / n as f64,
            mb_per_s(n * PAYLOAD, t)
        );
        Ok(())
    };
    line("AES-CTR", true, false)?;
    line("HMAC-SHA1", false, true)?;
    line("both", true, true)
}
