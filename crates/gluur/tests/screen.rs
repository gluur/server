//! The tiny screen on the device: what it shows, when it is dark, and that nothing waits for it.

mod common;

use std::io::Write;
use std::time::{Duration, Instant};

use common::{PASSWORD, Server, a_moment, ask, eventually, has_control, lines, signal, user};
use gluur_client::Client;
use gluur_core::power::Computer;
use gluur_core::screen::{Dark, Keys, Place, Seen, Setup};
use gluur_core::video::Signal as Input;
use gluur_screen::Keeper;
use hyper::StatusCode;
use rustix::process::Signal;
use serde_json::{Value, json};
use tiny_screen::Mono;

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

fn place() -> Place {
    Place {
        // Nobody says what the network calls this computer.
        name: String::new(),
        address: Some([127, 0, 0, 1].into()),
        v6: false,
    }
}

/// The page after so many presses.
fn page(seen: Seen, presses: usize, size: (u16, u16)) -> Vec<u8> {
    page_at(place(), seen, presses, size)
}

fn page_at(place: Place, seen: Seen, presses: usize, (w, h): (u16, u16)) -> Vec<u8> {
    let now = Instant::now();
    let mut k = Keeper::new(0, now);
    k.place(place, now);
    k.seen(seen, true, now);
    for _ in 0..presses {
        k.press(now);
    }
    gluur_screen::draw(&k, w, h, now).to_png(4)
}

const LARGE: (u16, u16) = (128, 64);

fn picture(server: &Server) -> Vec<u8> {
    std::fs::read(server.dir.0.join("sim/sim-display.png")).unwrap_or_default()
}

fn shows(server: &Server, what: &str, wanted: &[u8]) {
    let end = Instant::now() + Duration::from_secs(10);
    // The last one that was not dark.
    let (dark, mut last) = (Mono::new(LARGE.0, LARGE.1).to_png(4), Vec::new());
    loop {
        let shown = picture(server);
        if shown == wanted {
            return;
        }
        if shown != dark {
            last = shown;
        }
        if Instant::now() > end {
            if let Some(folder) = std::env::var_os("GLUUR_PICTURES").map(std::path::PathBuf::from) {
                std::fs::write(folder.join("wanted.png"), wanted).unwrap();
                std::fs::write(folder.join("shown.png"), &last).unwrap();
            }
            panic!("the screen does not show: {what}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn press(server: &Server) {
    let key = server.dir.0.join("sim/sim-key");
    let mut key = std::fs::OpenOptions::new().write(true).open(key).unwrap();
    key.write_all(b"\n").unwrap();
}

fn switched(server: &Server) -> Vec<String> {
    lines(&server.dir.0.join("sim/sim-display.log"))
}

fn is(server: &Server, on: bool, times: usize) {
    let word = if on { "on" } else { "off" };
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let all = switched(server);
        let count = all.iter().filter(|l| *l == word).count();
        // On a busy computer it can be off again before we look, and then the next step finds out.
        let now = on || all.last().is_some_and(|l| l == word);
        if now && count == times {
            return;
        }
        assert!(
            Instant::now() < end,
            "the screen is not {word} for time {times}: {all:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

async fn choose(c: &mut Client, minutes: u8) -> (StatusCode, Value) {
    c.call("POST", "/api/screen", Some(json!({ "minutes": minutes })))
        .await
}

#[tokio::test]
async fn the_button_goes_through_the_pages() {
    for size in [LARGE, (64, 32)] {
        let text = format!("{}x{}", size.0, size.1);
        let server = Server::with(&["--screen-size", &text]);
        let open = Seen {
            setup: Setup::Open,
            ..SIM
        };
        shows(&server, "setup", &page(open, 0, size));
        press(&server);
        a_moment().await;
        shows(&server, "still setup", &page(open, 0, size));
        let _owner = server.owner().await;
        for (i, name) in ["address", "status", "eyes", "in use", "address"]
            .into_iter()
            .enumerate()
        {
            shows(&server, name, &page(SIM, i, size));
            press(&server);
        }
        assert_eq!(switched(&server), ["on"]);
        // Nothing of what the button does reaches the computer.
        assert!(server.typed().is_empty());
        assert!(server.power().iter().all(|l| l.ends_with("up")));
    }
}

#[tokio::test]
async fn it_shows_the_name_that_the_system_announces_now() {
    let folder = common::Dir::new();
    let file = folder.0.join("name");
    let server = Server::with(&["--name-file", file.to_str().unwrap()]);
    let _owner = server.owner().await;
    let named = |name: &str| {
        let name = name.to_owned();
        page_at(Place { name, ..place() }, SIM, 0, LARGE)
    };
    shows(&server, "no name yet", &named(""));
    for name in ["gluur.local", "gluur-2.local"] {
        let new = folder.0.join("new");
        std::fs::write(&new, format!("{name}\n")).unwrap();
        std::fs::rename(&new, &file).unwrap();
        shows(&server, name, &named(name));
    }
    std::fs::remove_file(&file).unwrap();
    shows(&server, "no name any more", &named(""));
}

#[tokio::test]
async fn it_becomes_dark_and_news_wakes_it() {
    let server = Server::with(&["--screen-minute", "800"]);
    let mut c = server.owner().await;
    let anna = user(&mut c, "Anna", &["watch"]).await;
    let dark = Mono::new(LARGE.0, LARGE.1).to_png(4);
    // That was a login. On a slow computer it comes when the screen is dark already, and wakes it.
    a_moment().await;
    let times = eventually("the screen is dark", || {
        let all = switched(&server);
        (all.last()? == "off").then_some(all.len() / 2)
    });
    shows(&server, "nothing", &dark);

    // Somebody who can only watch.
    let mut watches = anna.page().await;
    ask(&mut watches, json!({ "type": "direct" })).await;
    is(&server, true, times + 1);
    let watched = Seen { viewers: 1, ..SIM };
    shows(&server, "watched", &page(watched, 3, LARGE));
    is(&server, false, times + 1);
    drop(watches);
    a_moment().await;
    assert_eq!(switched(&server).len(), 2 * times + 2);
}

#[tokio::test]
async fn it_becomes_dark_and_a_login_the_page_and_control_wake_it() {
    let server = Server::with(&["--screen-minute", "800"]);
    let mut c = server.owner().await;
    is(&server, true, 1);
    is(&server, false, 1);
    let mut second = server.client();
    assert_eq!(second.login_as("admin", PASSWORD).await.0, StatusCode::OK);
    is(&server, true, 2);
    shows(&server, "address", &page(SIM, 0, LARGE));
    is(&server, false, 2);
    // A person in the page.
    let on = Some(json!({ "on": true }));
    let (status, _) = c.call("POST", "/api/screen", on.clone()).await;
    assert_eq!(status, StatusCode::OK);
    is(&server, true, 3);
    shows(&server, "address", &page(SIM, 0, LARGE));
    is(&server, false, 3);
    // The button only wakes it, on the first page.
    press(&server);
    is(&server, true, 4);
    shows(&server, "address", &page(SIM, 0, LARGE));
    is(&server, false, 4);

    let mut mine = c.page().await;
    has_control(&mut mine).await;
    is(&server, true, 5);
    let used = Seen {
        viewers: 1,
        control: Some(0),
        ..SIM
    };
    shows(&server, "in use", &page(used, 3, LARGE));
    is(&server, false, 5);
    // And nobody any more.
    drop(mine);
    is(&server, true, 6);
    shows(&server, "free", &page(SIM, 3, LARGE));

    let mut anna = user(&mut c, "Anna", &["watch"]).await;
    let (status, _) = anna.call("POST", "/api/screen", on).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn the_time_can_be_chosen_and_stays() {
    let mut server = Server::with(&["--screen-minute", "300"]);
    let mut c = server.owner().await;
    let get = async |c: &mut Client| c.call("GET", "/api/screen", None).await;
    is(&server, true, 1);
    assert_eq!(
        get(&mut c).await,
        (
            StatusCode::OK,
            json!({ "possible": true, "button": true, "touch": false, "minutes": 5, "works": true, "can_press": false, "power_buttons": false, "rotation": 0, "main": "address", "mains": ["address", "status", "face"], "live": false })
        )
    );
    is(&server, false, 1);
    // A change does not wake it,
    assert_eq!(choose(&mut c, 1).await.0, StatusCode::OK);
    a_moment().await;
    assert_eq!(switched(&server), ["on", "off"]);
    // but counts for the next time. An hour would be 18 seconds here.
    let start = Instant::now();
    press(&server);
    is(&server, false, 2);
    assert!(start.elapsed() < Duration::from_secs(5));
    // Who wants it lit for ever sees that at once.
    assert_eq!(choose(&mut c, 0).await.0, StatusCode::OK);
    is(&server, true, 3);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(switched(&server).last().unwrap(), "on");

    for bad in [2, 255] {
        let (status, _) = choose(&mut c, bad).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    let mut anna = user(&mut c, "Anna", &["watch", "input", "power"]).await;
    assert_eq!(choose(&mut anna, 5).await.0, StatusCode::FORBIDDEN);

    server.restart(&["--screen-minute", "300"]);
    let mut c = server.client();
    assert_eq!(c.login_as("admin", PASSWORD).await.0, StatusCode::OK);
    assert_eq!(get(&mut c).await.1["minutes"], 0);
    assert_eq!(server.import(Some("[screen]\noff_after = 60\n")), Some(0));
    server.restart(&[]);
    let mut c = server.client();
    assert_eq!(c.login_as("admin", PASSWORD).await.0, StatusCode::OK);
    assert_eq!(get(&mut c).await.1["minutes"], 60);

    let server = Server::with(&["--screen", "off"]);
    let mut c = server.owner().await;
    assert_eq!(get(&mut c).await.1["possible"], false);
    assert_eq!(choose(&mut c, 5).await.0, StatusCode::CONFLICT);
    assert_eq!(server.role("screen"), None);
}

/// The time and the button do not need the web role, and nobody waits for a screen that hangs.
#[tokio::test]
async fn each_role_works_when_the_other_one_hangs() {
    let server = Server::with(&["--screen-minute", "800"]);
    let mut c = server.owner().await;
    is(&server, true, 1);
    signal(&server, "web", Signal::STOP);
    is(&server, false, 1);
    press(&server);
    is(&server, true, 2);
    is(&server, false, 2);
    signal(&server, "web", Signal::CONT);

    let hangs = signal(&server, "screen", Signal::STOP);
    for minutes in [1, 5, 15, 60, 1, 5] {
        let start = Instant::now();
        assert_eq!(choose(&mut c, minutes).await.0, StatusCode::OK);
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    let mut mine = c.page().await;
    has_control(&mut mine).await;
    ask(&mut mine, json!({ "type": "press", "press": "short" })).await;
    eventually("the buttons of the computer work", || {
        let all = server.power();
        all.iter().any(|l| l == "power down").then_some(())
    });
    // It is started again, and then it knows everything.
    signal(&server, "screen", Signal::KILL);
    eventually("a new role", || {
        server.role("screen").filter(|p| *p != hangs)
    });
    is(&server, true, 3);
    // The press has turned the computer off.
    let used = Seen {
        signal: Input::None,
        computer: Computer::Off,
        control: Some(0),
        ..SIM
    };
    shows(&server, "address", &page(used, 0, LARGE));
    // The web role is new: it says what it knows, and that is no reason to wake.
    is(&server, false, 3);
    signal(&server, "web", Signal::KILL);
    a_moment().await;
    a_moment().await;
    assert_eq!(switched(&server).len(), 6);
}
