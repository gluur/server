//! Somebody works over a weak network. It may be slow, but no letter comes twice or is lost, and nothing stays down. The same with the page in a browser is in
//! `browser.rs`.

mod common;
#[path = "common/hands.rs"]
mod hands;

use std::time::Duration;

use common::{Server, a_moment, eventually, has_control};
use futures_util::{SinkExt, StreamExt};
use gluur_client::weak::{Link, Weak};
use gluur_client::{Client, Page, direct, heard};
use gluur_core::random::Random;
use hands::{Act, CTRL, Script, TEXT, Z, check_everything, everything, got};
use serde_json::{Value, json};
use tokio::time::{Instant, sleep_until};
use tokio_tungstenite::tungstenite::Message;

/// Sends what `page/input.js` sends.
struct Hands {
    page: Page,
    modifiers: u8,
    down: Vec<(u8, Instant)>,
    button: bool,
    place: (u16, u16),
    /// When it says again what is down: the keys, and the others.
    beat: Option<Instant>,
    repeat: Instant,
}

const BEAT: Duration = Duration::from_millis(50);
const HELD: Duration = Duration::from_millis(185);
const REPEAT: Duration = Duration::from_millis(500);

impl Hands {
    fn new(page: Page) -> Self {
        Hands {
            page,
            modifiers: 0,
            down: Vec::new(),
            button: false,
            place: (0, 0),
            beat: None,
            repeat: Instant::now() + REPEAT,
        }
    }

    async fn send(&mut self, m: Vec<u8>) {
        self.page.send(Message::binary(m)).await.unwrap();
    }

    async fn report(&mut self) {
        let now = Instant::now();
        let mut m = vec![0; 14];
        (m[0], m[1]) = (7, self.modifiers);
        self.beat = (!self.down.is_empty()).then_some(now + BEAT);
        for (i, (key, since)) in self.down.iter().take(6).enumerate() {
            let age = now - *since;
            m[2 + i] = *key;
            m[8 + i] = (age.as_millis() / 4).min(255) as u8;
            if age < HELD {
                self.beat = self.beat.min(Some(*since + HELD));
            }
        }
        self.send(m).await;
    }

    async fn point(&mut self) {
        let [x, y] = [(self.place.0, 1280), (self.place.1, 720)]
            .map(|(at, size)| (u32::from(at) * 32767 / size) as u16);
        let mut m = vec![2, self.button.into()];
        m.extend(x.to_le_bytes());
        m.extend(y.to_le_bytes());
        m.push(0);
        self.send(m).await;
    }

    async fn act(&mut self, act: Act) {
        match act {
            Act::Key(key, down) => {
                self.down.retain(|(k, _)| *k != key);
                if down {
                    self.down.push((key, Instant::now()));
                }
                self.report().await;
            }
            Act::Modifier(bit, down) => {
                self.modifiers = self.modifiers & !bit | if down { bit } else { 0 };
                self.report().await;
            }
            Act::Move(x, y) => {
                self.place = (x, y);
                self.point().await;
            }
            Act::Button(down) => {
                self.button = down;
                self.point().await;
            }
        }
    }

    /// Does all this and waits for `more`, or until the connection breaks.
    async fn play(&mut self, script: &Script, more: u64) {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let acts = script.sorted();
        let end = at(acts.last().map_or(0, |a| a.0) + more);
        let mut acts = acts.into_iter().peekable();
        loop {
            let next = acts.peek().map_or(end, |a| at(a.0));
            tokio::select! {
                biased;
                () = sleep_until(next) => match acts.next() {
                    Some((_, act)) => self.act(act).await,
                    None => return,
                },
                () = sleep_until(self.beat.unwrap_or(end)), if self.beat.is_some() => self.report().await,
                () = sleep_until(self.repeat) => {
                    self.repeat = Instant::now() + REPEAT;
                    if self.down.is_empty() && self.modifiers != 0 {
                        self.report().await;
                    }
                    if self.button {
                        self.point().await;
                    }
                }
                m = self.page.next() => {
                    let Some(Ok(m)) = m else { return };
                    if let Message::Text(t) = m {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        heard(&mut self.page, &v).await;
                    }
                }
            }
        }
    }
}

/// The server, and somebody who reaches it over this network and has control.
async fn over(link: Link) -> (Server, Weak, Client, Hands) {
    let server = Server::start();
    let mut c = server.owner().await;
    let weak = Weak::new(ANY.parse().unwrap(), server.address, link).unwrap();
    c.address = weak.address;
    let mut page = c.page().await;
    has_control(&mut page).await;
    (server, weak, c, Hands::new(page))
}

const ANY: &str = "127.0.0.1:0";

async fn works_over(who: &str, link: Link) {
    let (server, _weak, _, mut hands) = over(link).await;
    hands.play(&everything(link.seed), 3000).await;
    check_everything(&server, &format!("{who}, seed {}", link.seed));
}

#[tokio::test]
async fn a_good_network() {
    works_over("good", Link::GOOD).await;
}

#[tokio::test]
async fn a_network_that_takes_2_to_400_ms() {
    let one = |seed| works_over("jumpy", Link::jumpy(seed));
    tokio::join!(one(1), one(2), one(3), one(4));
}

#[tokio::test]
async fn a_network_that_stands_still_again_and_again() {
    let one = |seed| works_over("pausing", Link::pausing(seed));
    tokio::join!(one(1), one(2), one(3), one(4));
}

/// Without WebRTC, over a connection that carries less than half of the pictures. It stands still for 3 s, and afterwards the picture must not stay
/// as old as it was then.
#[tokio::test]
async fn the_picture_does_not_get_older_and_older() {
    let link = Link {
        rate: 1e6 / 8.0,
        ..Link::GOOD
    };
    let server = Server::start();
    server.screen("busy");
    let mut c = server.owner().await;
    let weak = Weak::new(ANY.parse().unwrap(), server.address, link).unwrap();
    // When each picture came, by the clock of the pictures.
    let start = Instant::now();
    let good = direct(&mut c.page().await, 60, Duration::from_secs(10)).await;
    let way = |(at, made): (&Duration, &f64)| at.as_secs_f64() - made;
    let ways = good.at.iter().zip(&good.made).map(way);
    let fastest = ways.fold(f64::INFINITY, f64::min);
    c.address = weak.address;
    let mut page = c.page().await;
    let later = start.elapsed().as_secs_f64();
    let pause = async {
        tokio::time::sleep(Duration::from_secs(5)).await;
        weak.is_silent();
        tokio::time::sleep(Duration::from_secs(3)).await;
        weak.works();
    };
    let time = Duration::from_secs(35);
    let (p, ()) = tokio::join!(direct(&mut page, usize::MAX, time), pause);
    let all = p.at.iter().zip(&p.made);
    // Twelve seconds are enough to forget it.
    let ages: Vec<_> = all
        .filter(|(at, _)| at.as_secs() >= 20)
        .map(|p| way(p) + later - fastest)
        .collect();
    let oldest = ages.iter().copied().fold(0.0, f64::max);
    println!("{} pictures, the oldest {oldest:.1} s", ages.len());
    assert!(ages.len() > 15 && oldest < 5.0, "{oldest:.1} s: {ages:.1?}");
}

const BOTH: [&str; 2] = ["modifiers 01", "the mouse button"];

/// Ctrl, a key and the mouse button are down.
fn all_down() -> Script {
    let acts = [
        (0, Act::Move(300, 300)),
        (100, Act::Modifier(CTRL, true)),
        (150, Act::Key(Z, true)),
        (170, Act::Button(true)),
    ];
    let mut s = Script::default();
    acts.into_iter().for_each(|(at, act)| s.add(at, act));
    s
}

fn nothing_down(server: &Server) {
    eventually("everything is up", || {
        let g = got(&server.record());
        (g.down.is_empty() && !g.clicks.is_empty()).then_some(())
    });
}

#[tokio::test]
async fn a_connection_that_breaks_leaves_nothing_down() {
    for seed in 1..=3 {
        let (server, weak, c, mut hands) = over(Link::jumpy(seed)).await;
        hands.play(&all_down(), 1000).await;
        let g = got(&server.record());
        // The key may just have been let go, because its report was late.
        assert!(g.down.ends_with(&BOTH.map(str::to_owned)), "{g:?}");
        weak.breaks();
        nothing_down(&server);
        a_moment().await;
        let before = got(&server.record()).text;
        assert!(c.try_connect().await.is_err());
        weak.works();
        // As the page does it.
        let mut page = c.page().await;
        let m = json!({ "type": "resume" }).to_string();
        page.send(Message::text(m)).await.unwrap();
        has_control(&mut page).await;
        let mut s = Script::default();
        s.text(TEXT, &mut Random::new(seed));
        Hands::new(page).play(&s, 1000).await;
        nothing_down(&server);
        let g = got(&server.record());
        assert_eq!(g.text, before + TEXT);
        assert_eq!(g.clicks.len(), 2, "{:?}", g.clicks);
    }
}

/// As long as nobody hears of it, everything is let go after 3 s, and what comes then is old: a short touch stays one letter, and a click one click.
#[tokio::test]
async fn after_a_long_silence_nothing_comes_twice() {
    let (server, weak, _, mut hands) = over(Link::jumpy(1)).await;
    hands.play(&all_down(), 0).await;
    eventually("all arrives", || {
        let down = got(&server.record()).down;
        down.ends_with(&BOTH.map(str::to_owned)).then_some(())
    });
    weak.is_silent();
    let mut s = Script::default();
    s.add(20, Act::Key(Z, false));
    s.add(700, Act::Button(false));
    s.add(700, Act::Modifier(CTRL, false));
    hands.play(&s, 4000).await;
    let g = got(&server.record());
    assert_eq!((g.down.len(), &*g.text), (0, "^z"));
    weak.works();
    let mut s = Script::default();
    s.text(TEXT, &mut Random::new(1));
    hands.play(&s, 1000).await;
    nothing_down(&server);
    let g = got(&server.record());
    assert_eq!(g.text, format!("^z{TEXT}"));
    assert_eq!(g.clicks.len(), 2, "{:?}", g.clicks);
}
