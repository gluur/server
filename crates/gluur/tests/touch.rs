//! The touch screen with colours: its pages, its light, and the buttons for the computer that an administrator must allow.

mod common;
#[path = "common/updates.rs"]
mod updates;

use std::io::Write;
use std::time::{Duration, Instant};

use common::{PASSWORD, Server, a_moment, eventually, has_control, lines, signal, user};
use gluur_client::Client;
use gluur_core::board::Touch;
use gluur_core::power::Computer;
use gluur_core::screen::{Dark, Keys, Place, Seen, Setup};
use gluur_core::video::Signal as Input;
use gluur_screen::{Face, Keeper, Mood, Scene, Sheet, Touched, show};
use hyper::StatusCode;
use rustix::process::Signal;
use serde_json::json;

const SIM: Seen = Seen {
    setup: Setup::Done,
    signal: Input::Active {
        width: 1280,
        height: 720,
        fps: 30,
    },
    computer: Computer::On,
    viewers: 0,
    control: None,
    taken: 0,
    dark: Dark::Five,
    keys: Keys::NONE,
    update: None,
    failed: false,
    logins: 0,
    wanted: 0,
};
const BOTH: Keys = Keys {
    power: true,
    reset: true,
};
const POWER: &str = "80 120\n";
const RESET: &str = "220 120\n";

fn start(more: &[&str]) -> Server {
    let mut all = vec!["--board", "sim-touch"];
    all.extend(more);
    Server::with(&all)
}

/// The page after so many taps, and with closed eyes, open ones or none.
fn scene(seen: Seen, taps: usize) -> Sheet {
    scene_at(0, seen, taps)
}

/// The same for a server that was told its port.
fn scene_at(port: u16, seen: Seen, taps: usize) -> Sheet {
    let now = Instant::now();
    let mut t = Touched::new(Keeper::new(port, now), (280, 240), now);
    t.place(
        Place {
            name: String::new(),
            address: Some([127, 0, 0, 1].into()),
            v6: false,
        },
        now,
    );
    t.seen(seen, true, now);
    for _ in 0..taps {
        t.touch(Touch::At(5, 235), now);
        t.touch(Touch::Up, now);
    }
    t.sheet(now)
}

fn shows(server: &Server, what: &str, sheet: &Sheet) {
    shows_as(server, what, show(sheet, 280, 240));
}

fn shows_as(server: &Server, what: &str, picture: tiny_screen::Colors) {
    let wanted = picture.to_png();
    let end = Instant::now() + Duration::from_secs(12);
    let file = server.dir.0.join("sim/sim-display.png");
    while std::fs::read(&file).unwrap_or_default() != wanted {
        if Instant::now() > end {
            if let Some(folder) = std::env::var_os("GLUUR_PICTURES").map(std::path::PathBuf::from) {
                std::fs::write(folder.join("wanted.png"), wanted).unwrap();
                std::fs::copy(&file, folder.join("shown.png")).unwrap();
            }
            panic!("the screen does not show: {what}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn finger(server: &Server, what: &str) {
    let pipe = server.dir.0.join("sim/sim-touch");
    let mut pipe = std::fs::OpenOptions::new().write(true).open(pipe).unwrap();
    pipe.write_all(what.as_bytes()).unwrap();
}

fn tap(server: &Server) {
    finger(server, "5 235\nup\n");
}

/// To the right, or with less than nothing to the left.
fn swipe(server: &Server, by: i32) {
    let (half, end) = (150 + by / 2, 150 + by);
    finger(server, &format!("150 60\n{half} 62\n{end} 64\nup\n"));
}

fn light(server: &Server) -> Vec<String> {
    lines(&server.dir.0.join("sim/sim-display.log"))
}

async fn allow(c: &mut Client, on: bool) -> StatusCode {
    let what = json!({ "power_buttons": on });
    c.call("POST", "/api/screen", Some(what)).await.0
}

/// How often a button of the computer went down.
fn presses(server: &Server) -> Vec<String> {
    let all = server.power();
    all.into_iter().filter(|l| l.ends_with("down")).collect()
}

#[tokio::test]
async fn taps_go_through_the_pages_and_nothing_reaches_the_computer() {
    let server = start(&[]);
    let open = Seen {
        setup: Setup::Open,
        ..SIM
    };
    shows(&server, "setup", &scene(open, 0));
    tap(&server);
    a_moment().await;
    shows(&server, "still setup", &scene(open, 0));
    let c = server.owner().await;
    shows(&server, "ready", &scene(SIM, 0));
    // A simulated board measures nothing, so this page is always the same.
    tap(&server);
    shows(&server, "vitals", &scene(SIM, 1));
    swipe(&server, 60);
    shows(&server, "ready again", &scene(SIM, 0));
    swipe(&server, -60);
    shows(&server, "vitals", &scene(SIM, 1));
    swipe(&server, 60);
    shows(&server, "ready again", &scene(SIM, 0));
    // Where the keys would be.
    swipe(&server, 60);
    finger(&server, POWER);
    tokio::time::sleep(Duration::from_secs(3)).await;
    finger(&server, "up\n");
    a_moment().await;
    assert!(presses(&server).is_empty() && server.typed().is_empty());

    let mut mine = c.page().await;
    has_control(&mut mine).await;
    let used = Seen {
        viewers: 1,
        control: Some(0),
        ..SIM
    };
    shows(&server, "in use", &scene(used, 0));
    // It blinks.
    let sheet = scene(used, 0);
    let Scene::InUse { time, .. } = &sheet.scene else {
        panic!("another page")
    };
    let face = Face {
        mood: Mood::Aside,
        lids: Face::CLOSED,
        look: (0, 0),
    };
    let half = |lids| Sheet {
        scene: Scene::InUse {
            face: Face { lids, ..face },
            time: time.clone(),
        },
        ..sheet
    };
    let wanted: Vec<_> = (3..=Face::CLOSED)
        .map(|l| show(&half(l), 280, 240).to_png())
        .collect();
    let file = server.dir.0.join("sim/sim-display.png");
    eventually("closed eyes", || {
        let is = std::fs::read(&file).unwrap_or_default();
        wanted.contains(&is).then_some(())
    });
}

#[tokio::test]
async fn an_administrator_allows_the_buttons_and_a_finger_must_hold_them() {
    let server = start(&[]);
    let mut c = server.owner().await;
    let get = c.call("GET", "/api/screen", None).await.1;
    assert_eq!(
        (&get["touch"], &get["can_press"], &get["power_buttons"]),
        (&json!(true), &json!(true), &json!(false))
    );
    let mut anna = user(&mut c, "Anna", &["watch", "input", "power"]).await;
    assert_eq!(allow(&mut anna, true).await, StatusCode::FORBIDDEN);
    assert_eq!(allow(&mut c, true).await, StatusCode::OK);
    let with = Seen { keys: BOTH, ..SIM };
    let to_power = async || {
        shows(&server, "ready", &scene(with, 0));
        // One to the right of the first is the last.
        swipe(&server, 60);
        shows(&server, "power", &scene(with, 7));
    };
    to_power().await;

    // Too short, or a finger that slips.
    finger(&server, POWER);
    tokio::time::sleep(Duration::from_secs(1)).await;
    finger(&server, "up\n");
    finger(&server, POWER);
    tokio::time::sleep(Duration::from_millis(500)).await;
    finger(&server, "150 230\n");
    tokio::time::sleep(Duration::from_secs(2)).await;
    finger(&server, "up\n");
    a_moment().await;
    assert!(presses(&server).is_empty());
    // It went down so far that it asked for the first page.
    to_power().await;

    finger(&server, RESET);
    eventually("reset", || {
        (presses(&server) == ["reset down"]).then_some(())
    });
    finger(&server, "up\n");

    // The setting ends while a finger is there.
    to_power().await;
    finger(&server, POWER);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(allow(&mut c, false).await, StatusCode::OK);
    tokio::time::sleep(Duration::from_secs(2)).await;
    finger(&server, "up\n");
    a_moment().await;
    assert_eq!(presses(&server).len(), 1);
    assert_eq!(allow(&mut c, true).await, StatusCode::OK);

    to_power().await;
    finger(&server, POWER);
    tokio::time::sleep(Duration::from_millis(2300)).await;
    assert_eq!(presses(&server).len(), 1, "only when it lets go");
    finger(&server, "up\n");
    eventually("power", || {
        (presses(&server) == ["reset down", "power down"]).then_some(())
    });
}

#[tokio::test]
async fn the_power_key_forces_off_after_eight_seconds() {
    let mut server = start(&[]);
    // Otherwise the end of this one can take the pipe away from the next.
    let open = Seen {
        setup: Setup::Open,
        ..SIM
    };
    shows(&server, "setup", &scene(open, 0));
    assert_eq!(
        server.import(Some("[screen]\npower_buttons = true\n")),
        Some(0)
    );
    server.restart(&["--board", "sim-touch"]);
    let _c = server.owner().await;
    let with = Seen { keys: BOTH, ..SIM };
    shows(&server, "ready", &scene(with, 0));
    swipe(&server, 60);
    shows(&server, "power", &scene(with, 7));
    let begin = Instant::now();
    finger(&server, POWER);
    eventually("the button goes down", || {
        (presses(&server) == ["power down"]).then_some(())
    });
    assert!(begin.elapsed() >= Duration::from_secs(8));
    let down = Instant::now();
    finger(&server, "up\n");
    // The role for the buttons times it, and not the finger.
    eventually("the button goes up", || {
        let all = server.power();
        let down = all.iter().position(|l| l == "power down")?;
        all[down..].iter().any(|l| l == "power up").then_some(())
    });
    assert!(down.elapsed() > Duration::from_secs(5));
}

#[tokio::test]
async fn it_becomes_darker_and_then_dark() {
    let server = start(&["--screen-minute", "700"]);
    let mut c = server.owner().await;
    eventually("dark", || {
        light(&server)
            .last()
            .is_some_and(|l| l == "off")
            .then_some(())
    });
    assert_eq!(light(&server), ["light 100", "on", "light 32", "off"]);
    // The first touch only wakes it.
    tap(&server);
    shows(&server, "ready", &scene(SIM, 0));
    // The picture is there a moment before the light.
    eventually("lit again", || {
        (light(&server).get(4..6)? == ["light 100", "on"]).then_some(())
    });
    // Without the web role it still becomes dark.
    signal(&server, "web", Signal::STOP);
    eventually("dark again", || (light(&server).len() == 8).then_some(()));
    signal(&server, "web", Signal::CONT);
    let (status, _) = c.call("POST", "/api/screen", Some(json!({}))).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn boards_without_touch_refuse_the_setting() {
    for board in ["sim", "sim-lite"] {
        let server = Server::with(&["--board", board]);
        let mut c = server.owner().await;
        assert_eq!(allow(&mut c, true).await, StatusCode::CONFLICT, "{board}");
    }
    let mut server = start(&[]);
    let mut c = server.owner().await;
    assert_eq!(allow(&mut c, true).await, StatusCode::OK);
    let with = Seen { keys: BOTH, ..SIM };
    shows(&server, "ready", &scene(with, 0));
    server.restart(&["--board", "sim-touch"]);
    let mut c = server.client();
    assert_eq!(c.login_as("admin", PASSWORD).await.0, StatusCode::OK);
    let get = c.call("GET", "/api/screen", None).await.1;
    assert_eq!(get["power_buttons"], true);
}

/// An administrator turns the picture, and the fingers go with it.
#[tokio::test]
async fn the_picture_and_the_fingers_can_be_turned() {
    let mut server = start(&[]);
    let mut c = server.owner().await;
    let mut anna = user(&mut c, "Anna", &["watch", "input", "power"]).await;
    let turn = async |c: &mut Client, by: i32| {
        let what = json!({ "rotation": by });
        c.call("POST", "/api/screen", Some(what)).await.0
    };
    assert_eq!(turn(&mut anna, 90).await, StatusCode::FORBIDDEN);
    for wrong in [45, 360] {
        let status = turn(&mut c, wrong).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    shows(&server, "ready", &scene(SIM, 0));
    for (by, quarters) in [(90, 1), (180, 2), (270, 3), (0, 0), (90, 1)] {
        assert_eq!(turn(&mut c, by).await, StatusCode::OK);
        let turn = tiny_screen::Turn::clockwise(quarters);
        let (w, h) = turn.size((280, 240));
        let picture = |taps| show(&scene(SIM, taps), w, h).turned(turn);
        shows_as(&server, "turned", picture(0));
        // Down on the glass is to the right in a picture that is turned to the right.
        if by == 90 {
            finger(&server, "150 140\n151 100\n152 60\nup\n");
            shows_as(&server, "vitals", picture(1));
            finger(&server, "150 60\n151 100\n152 140\nup\n");
            shows_as(&server, "back", picture(0));
        }
    }
    server.restart(&["--board", "sim-touch"]);
    let turn = tiny_screen::Turn::clockwise(1);
    shows_as(
        &server,
        "still turned",
        show(&scene(SIM, 0), 240, 280).turned(turn),
    );
    let mut c = server.client();
    assert_eq!(c.login_as("admin", PASSWORD).await.0, StatusCode::OK);
    let get = c.call("GET", "/api/screen", None).await.1;
    assert_eq!(get["rotation"], 90);
}

/// It comes when somebody wakes the screen, and a swipe down goes there.
#[tokio::test]
async fn an_administrator_chooses_the_main_page() {
    let mut server = start(&[]);
    let mut c = server.owner().await;
    let mut anna = user(&mut c, "Anna", &["watch", "input", "power"]).await;
    let set = async |c: &mut Client, page: &str| {
        let what = json!({ "main": page });
        c.call("POST", "/api/screen", Some(what)).await.0
    };
    assert_eq!(set(&mut anna, "vitals").await, StatusCode::FORBIDDEN);
    for wrong in ["power", "address", ""] {
        let status = set(&mut c, wrong).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{wrong}");
    }
    shows(&server, "ready", &scene(SIM, 0));
    assert_eq!(set(&mut c, "vitals").await, StatusCode::OK);
    shows(&server, "vitals", &scene(SIM, 1));
    swipe(&server, 60);
    shows(&server, "ready again", &scene(SIM, 0));
    finger(&server, "150 60\n151 100\n152 140\nup\n");
    shows(&server, "vitals again", &scene(SIM, 1));
    server.restart(&["--board", "sim-touch"]);
    shows(&server, "vitals after a start", &scene(SIM, 1));
}

/// The display shows what the computer shows only if an administrator allows it, and only on that page.
#[tokio::test]
async fn the_live_picture_needs_an_administrator() {
    let server = start(&[]);
    let mut c = server.owner().await;
    let mut anna = user(&mut c, "Anna", &["watch", "input", "power"]).await;
    let set = async |c: &mut Client, on: bool| {
        let what = json!({ "live": on });
        c.call("POST", "/api/screen", Some(what)).await.0
    };
    assert_eq!(set(&mut anna, true).await, StatusCode::FORBIDDEN);
    shows(&server, "ready", &scene(SIM, 0));
    for _ in 0..3 {
        tap(&server);
    }
    shows(&server, "drawn", &scene(SIM, 3));
    // Longer than a small picture needs.
    tokio::time::sleep(Duration::from_secs(1)).await;
    shows(&server, "still drawn", &scene(SIM, 3));
    // The drawing has its eyes there, and nothing at the sides.
    let file = server.dir.0.join("sim/sim-display.png");
    let shown = || std::fs::read(&file).unwrap_or_default();
    let drawn = shown();
    assert_eq!(set(&mut c, true).await, StatusCode::OK);
    let mut all = std::collections::HashSet::new();
    eventually("pictures that change", || {
        all.insert(shown());
        (all.len() > 8).then_some(())
    });
    assert_eq!(set(&mut c, false).await, StatusCode::OK);
    shows(&server, "drawn again", &scene(SIM, 3));
    assert!(!drawn.is_empty());
    if let Some(folder) = std::env::var_os("GLUUR_PICTURES").map(std::path::PathBuf::from) {
        let largest = all.iter().max_by_key(|p| p.len()).unwrap();
        std::fs::write(folder.join("live.png"), largest).unwrap();
    }
    // And with somebody who watches: both work at the same time.
    assert_eq!(set(&mut c, true).await, StatusCode::OK);
    let mut page = c.page().await;
    has_control(&mut page).await;
    let before = shown();
    eventually("another picture", || (shown() != before).then_some(()));
}

/// Nobody should unplug the device now, so the screen says that, and stops when nothing more comes.
#[tokio::test]
async fn an_update_is_shown_as_long_as_it_goes_on() {
    use tokio::io::AsyncWriteExt;
    let d = updates::Device::with_systems_for("sim-touch");
    let mut c = d.server.owner().await;
    let ready = scene_at(c.address.port(), SIM, 0);
    shows(&d.server, "ready", &ready);
    let what = json!({ "password": PASSWORD });
    let (status, body) = c.call("POST", "/api/update/permit", Some(what)).await;
    assert_eq!(status, StatusCode::OK);
    let parts = updates::parts("1.1.0", updates::program());
    let new = updates::system("1.1.0", "9.0.0", "sim-touch", parts, 0);
    let head = format!(
        "PUT /api/update HTTP/1.1\r\nhost: {}\r\norigin: {}\r\ncookie: __Host-gluur={}\r\nupdate-permit: {}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        c.address,
        c.origin(),
        c.cookie.clone().unwrap(),
        body["permit"].as_str().unwrap(),
        new.len()
    );
    let half = new.len() / 2 + 1;
    let mut upload = c.connect().await;
    upload.write_all(head.as_bytes()).await.unwrap();
    upload.write_all(&new[..half]).await.unwrap();
    upload.flush().await.unwrap();
    let update = Sheet {
        scene: Scene::Update { percent: 50 },
        page: None,
    };
    shows(&d.server, "half of it", &update);
    drop(upload);
    shows(&d.server, "ready again", &ready);
}
