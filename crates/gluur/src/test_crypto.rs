//! `gluur test-crypto`: compares the crypto engine with our software, for several viewers. It needs no video and no network.

use std::io;

use board_sg2002::{forget_packet_crypto, packet_crypto, prepare_packet_crypto};
use gluur_core::board::{OpenPacketCrypto, PACKETS, PacketCrypto, PacketKeys, PlainPacket};
use gluur_core::steps;

use crate::Options;
use crate::sandbox::{self, Layers, Place, Role};

const VIEWERS: u8 = 6;

fn keys(viewer: u8) -> PacketKeys {
    PacketKeys {
        cipher: [viewer.wrapping_mul(29) ^ 0x5a; 16],
        auth: [viewer.wrapping_mul(31) ^ 0xa5; 20],
    }
}

/// One full call. Whether the result is what our software makes.
fn compare(chip: &mut dyn PacketCrypto, viewer: u8, call: u8) -> bool {
    let make = || -> Vec<Vec<u8>> {
        (0..PACKETS)
            .map(|i| vec![viewer ^ call ^ i as u8; 200 + 60 * i + PlainPacket::TAG])
            .collect()
    };
    fn plain(all: &mut [Vec<u8>], call: u8) -> Vec<PlainPacket<'_>> {
        let one = |(i, data)| {
            let mut counter = [call; 16];
            counter[13] = i as u8;
            counter[14..].fill(0);
            PlainPacket {
                data,
                header: 24,
                rollover: call.into(),
                counter,
            }
        };
        let all = all.iter_mut().map(Vec::as_mut_slice).enumerate();
        all.map(one).collect()
    }
    let (mut ours, mut theirs) = (make(), make());
    for p in &mut plain(&mut ours, call) {
        gluur_rtc::crypto::protect(&keys(viewer), p);
    }
    chip.protect(&mut plain(&mut theirs, call)) == PACKETS && ours == theirs
}

/// One viewer after another.
fn in_turn(
    open: OpenPacketCrypto,
    before: fn() -> io::Result<()>,
    after: fn(),
) -> io::Result<bool> {
    let mut good = true;
    for viewer in 0..VIEWERS {
        before()?;
        steps::mark(format!("viewer {viewer}: set keys"));
        let Some(mut chip) = open(&keys(viewer)) else {
            return Ok(false);
        };
        for call in 0..3 {
            steps::note(format!("viewer {viewer}: protect, call {call}"));
            good &= compare(&mut *chip, viewer, call);
        }
        steps::note(format!("viewer {viewer}: gone"));
        drop(chip);
        after();
    }
    Ok(good)
}

/// Two viewers at once that take turns. Then one leaves and a new one gets its place.
fn together(open: OpenPacketCrypto) -> bool {
    steps::mark("two viewers at once");
    let (Some(mut a), Some(mut b)) = (open(&keys(1)), open(&keys(2))) else {
        return false;
    };
    let mut good = true;
    for call in 0..3 {
        steps::note(format!("both: protect, call {call}"));
        good &= compare(&mut *a, 1, call) && compare(&mut *b, 2, call);
    }
    drop(a);
    steps::mark("a third in place of the first");
    let Some(mut c) = open(&keys(3)) else {
        return false;
    };
    good && compare(&mut *c, 3, 0) && compare(&mut *b, 2, 3)
}

pub fn run(how: &str, options: &Options) -> io::Result<bool> {
    let good = match how {
        // As in the card test 3.
        "new" => in_turn(
            packet_crypto,
            || prepare_packet_crypto(1),
            forget_packet_crypto,
        )?,
        "reuse" => {
            prepare_packet_crypto(1)?;
            in_turn(packet_crypto, || Ok(()), || ())?
        }
        "together" => {
            prepare_packet_crypto(gluur_web::VIEWERS)?;
            together(packet_crypto)
        }
        // As the server does it.
        "confined" => {
            crate::start::folders(options)?;
            sandbox::begin()?;
            prepare_packet_crypto(gluur_web::VIEWERS)?;
            sandbox::enter(&Place::new(Role::Web, options), Layers::ALL)?;
            in_turn(packet_crypto, || Ok(()), || ())? && together(packet_crypto)
        }
        _ => return Err(io::Error::other("new, reuse, together or confined?")),
    };
    say!(
        "{} crypto engine, {how}: the packets are {}what our software makes",
        if good { "ok   " } else { "FAIL " },
        if good { "" } else { "not " }
    );
    say!("result: {}", if good { "PASS" } else { "FAIL" });
    Ok(good)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Software(PacketKeys);

    impl PacketCrypto for Software {
        fn takes(&self, _: usize, _: usize) -> bool {
            true
        }
        fn protect(&mut self, packets: &mut [PlainPacket<'_>]) -> usize {
            for p in packets.iter_mut() {
                gluur_rtc::crypto::protect(&self.0, p);
            }
            packets.len()
        }
    }

    #[test]
    fn right_and_wrong_engines_are_told_apart() {
        let right: OpenPacketCrypto = |k| Some(Box::new(Software(k.clone())));
        assert!(in_turn(right, || Ok(()), || ()).unwrap() && together(right));
        // One that keeps the keys of an earlier viewer.
        let wrong: OpenPacketCrypto = |_| Some(Box::new(Software(keys(1))));
        assert!(!in_turn(wrong, || Ok(()), || ()).unwrap() && !together(wrong));
    }
}
