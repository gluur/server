//! The same server behind three poor networks, which are made in this program.

use std::net::SocketAddr;
use std::time::Duration;

use gluur_client::{Pictures, Way, watch, watch_through};

use crate::choices::ready;
use crate::{Report, enter, part, password};

/// Packets have a part that is not video, and lost ones go out again.
const PACKETS: f64 = 1.06;
/// In bytes per second. Below this a network can hardly be too slow for the pictures.
const LEAST: f64 = 60_000.0;

pub async fn run(address: SocketAddr, code: &str, time: Duration) -> u32 {
    let mut r = Report {
        failed: 0,
        expected: 0.0,
    };
    let Some(c) = enter(address, code, &password()).await else {
        r.check(false, "no login");
        return r.failed;
    };
    let mut desk = c.page().await;
    ready(&mut desk).await;

    let free = Duration::from_secs(8);
    let p = watch(&mut c.page().await, usize::MAX, free).await;
    r.until_the_end("good network", &p);
    let (fps, need) = (p.rate(), bytes(&p) * PACKETS);
    say("good network", &p);
    let text = format!(
        "the pictures need {:.0} kB/s, at least {:.0} for this test",
        need / 1e3,
        LEAST / 1e3
    );
    r.check(need >= LEAST, &text);
    if r.failed > 0 {
        return r.failed;
    }

    let slow = Way {
        rate: need * 2.0 / 3.0,
        room: 100_000.0,
        ..Way::default()
    };
    let lossy = Way {
        rate: need * 1.3,
        room: 100_000.0,
        loss: 20,
        ..Way::default()
    };
    // Less room than one complete picture needs. Together with losses the server then often sends much less than it could: in a simulation
    // 14 to 91% of the pictures came. See notes/slow-networks.md.
    let narrow = Way {
        room: 20_000.0,
        ..lossy.clone()
    };
    // The part of the pictures that must come, and the longest time without one, which is also how late one may be, in ms.
    for (who, way, least, longest) in [
        ("two thirds of that", slow, 0.15, 3000.0),
        ("a third more, 2% lost", lossy, 0.8, 1500.0),
        ("the same with little room", narrow, 0.1, 3000.0),
    ] {
        println!(
            "info  {who}: {:.0} kB/s, {:.0} kB may wait",
            way.rate / 1e3,
            way.room / 1e3
        );
        let p = watch_through(&mut c.page().await, usize::MAX, time, way).await;
        r.until_the_end(who, &p);
        say(who, &p);
        let wanted = fps * time.as_secs_f64() * least;
        r.check(
            p.at.len() as f64 >= wanted,
            &format!("{who}: {} pictures, at least {wanted:.0}", p.at.len()),
        );
        let (gap, late) = (part(&p.gaps(), 100), part(&p.delays(), 100));
        let text = format!(
            "{who}: longest gap {gap:.0} ms, latest picture {late:.0} ms, at most {longest:.0}"
        );
        r.check(gap <= longest && late <= longest, &text);
    }
    let p = watch(&mut c.page().await, usize::MAX, Duration::from_secs(5)).await;
    say("good network again", &p);
    r.check(
        p.rate() > fps * 0.9 && p.breaks == 0,
        "afterwards all is as before",
    );
    r.failed
}

/// Bytes per second between the first and the last picture.
fn bytes(p: &Pictures) -> f64 {
    let sum: usize = p.sizes.iter().skip(1).sum();
    match (p.at.first(), p.at.last()) {
        (Some(a), Some(b)) if b > a => sum as f64 / (*b - *a).as_secs_f64(),
        _ => 0.0,
    }
}

fn say(who: &str, p: &Pictures) {
    let (gaps, delays) = (p.gaps(), p.delays());
    println!(
        "info  {who}: {:.1} pictures/s, {} complete, {} breaks, {} of {} packets lost, gap 99% {:.0} ms, extra delay middle {:.0} ms, 95% {:.0} ms",
        p.rate(),
        p.complete,
        p.breaks,
        p.lost,
        p.packets,
        part(&gaps, 99),
        part(&delays, 50),
        part(&delays, 95)
    );
}
