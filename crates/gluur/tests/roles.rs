//! Each role against a hostile partner on its socket.

mod common;

use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{Dir, Output, PROGRAM, eventually, lines};
use gluur_client::Client;
use gluur_core::handoff::{self, ToRole};
use gluur_core::input::ToInput;
use gluur_core::link::{Inbox, encode};
use gluur_core::power::Press;
use gluur_core::video::{FromVideo, ToVideo};
use hyper::StatusCode;

/// One role, started by this test instead of by `gluur run`.
struct Role {
    child: Child,
    control: Option<OwnedFd>,
    output: Output,
    dir: Dir,
}

impl Role {
    fn start(name: &str) -> Self {
        let dir = Dir::new();
        for d in ["web", "sim"] {
            std::fs::create_dir(dir.0.join(d)).unwrap();
        }
        let (control, theirs) = handoff::pair().unwrap();
        let mut child = Command::new(PROGRAM)
            .args([
                "role",
                name,
                "--board",
                "sim",
                "--listen",
                "127.0.0.1:0",
                "--state",
            ])
            .arg(&dir.0)
            .stdin(Stdio::from(theirs))
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = Output::default();
        output.follow(child.stderr.take().unwrap());
        if name == "input" {
            // As the starting process does it, before anything else.
            handoff::send_to_role(&control, ToRole::Buttons(None)).unwrap();
        }
        Role {
            child,
            control: Some(control),
            output,
            dir,
        }
    }

    /// Gives the role a new link and returns the other end.
    fn link(&self, message: fn(OwnedFd) -> ToRole) -> UnixStream {
        let (a, b) = handoff::stream_pair().unwrap();
        handoff::send_to_role(self.control.as_ref().unwrap(), message(b)).unwrap();
        let a = UnixStream::from(a);
        a.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        a
    }

    fn runs(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// The role must end by itself when the starting process is gone.
    fn ends(mut self) {
        self.control = None;
        eventually("the role ends", || (!self.runs()).then_some(()));
        assert!(
            self.child.wait().unwrap().success(),
            "{}",
            self.output.text()
        );
    }
}

impl Drop for Role {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn junk() -> Vec<Vec<u8>> {
    let mut all = vec![
        vec![0xff; 100],
        vec![0; 4],
        vec![1, 0, 0, 0, 99],
        vec![8, 0, 0, 0, 1, 0, 0xe0, 0, 0, 0, 0, 0],
        vec![2, 0, 0, 0, 3, 3],
    ];
    let mut x = 7u32;
    for len in 5..60 {
        all.push(
            (0..len)
                .map(|i| {
                    x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    // A plausible length now and then, so that the contents are looked at too.
                    if i > 0 && i < 4 { 0 } else { (x >> 24) as u8 }
                })
                .collect(),
        );
    }
    all
}

/// True if the other side closed the link.
fn is_closed(link: &mut UnixStream) -> bool {
    let mut buf = [0; 4096];
    loop {
        match link.read(&mut buf) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e) => return e.kind() == std::io::ErrorKind::ConnectionReset,
        }
    }
}

#[test]
fn the_input_role_passes_on_valid_input_only() {
    let mut role = Role::start("input");
    let record = role.dir.0.join("sim/sim-input.log");
    for bytes in junk() {
        let mut link = role.link(ToRole::Input);
        let _ = link.write_all(&bytes);
        let _ = link.shutdown(std::net::Shutdown::Write);
        assert!(is_closed(&mut link));
        assert!(role.runs(), "stopped by {bytes:?}\n{}", role.output.text());
    }
    // Only releases, which the role adds itself when a link closes, and no made-up keys.
    for line in lines(&record) {
        assert_eq!(line, "release");
    }
    let mut link = role.link(ToRole::Input);
    let mut bytes = Vec::new();
    encode(
        &ToInput::Keyboard {
            modifiers: 0,
            keys: [4, 0, 0, 0, 0, 0],
        },
        &mut bytes,
    );
    link.write_all(&bytes).unwrap();
    eventually("good input still works", || {
        lines(&record)
            .last()
            .is_some_and(|l| l == "keyboard 00 04")
            .then_some(())
    });
    drop(link);
    eventually("a closed link releases", || {
        lines(&record)
            .last()
            .is_some_and(|l| l == "release")
            .then_some(())
    });
    role.ends();
}

fn send(link: &mut UnixStream, m: &ToInput) {
    let mut bytes = Vec::new();
    encode(m, &mut bytes);
    link.write_all(&bytes).unwrap();
}

/// A web role that was taken over asks for presses all the time and does not read the answers.
#[test]
fn the_input_role_limits_the_power_buttons_itself() {
    let mut role = Role::start("input");
    let record = role.dir.0.join("sim/sim-power.log");
    let start = Instant::now();
    // New links do not help it either.
    while start.elapsed() < Duration::from_secs(12) {
        let mut link = role.link(ToRole::Input);
        for press in Press::ALL.iter().cycle().take(300) {
            send(&mut link, &ToInput::Press(*press));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let downs = lines(&record)
        .iter()
        .filter(|l| l.ends_with("down"))
        .count();
    // Half a second and the pause of two seconds, at the shortest.
    assert!((2..=5).contains(&downs), "{downs}: {:?}", lines(&record));
    // At its end it lets go of both buttons, whatever it was doing.
    role.control = None;
    eventually("the role ends", || (!role.runs()).then_some(()));
    assert!(lines(&record).ends_with(&["power up".into(), "reset up".into()]));
    role.ends();
}

#[test]
fn the_input_role_lets_go_when_the_web_role_hangs() {
    let role = Role::start("input");
    let record = role.dir.0.join("sim/sim-input.log");
    let mut link = role.link(ToRole::Input);
    let key = ToInput::Keyboard {
        modifiers: 2,
        keys: [0; 6],
    };
    let mouse = ToInput::Mouse {
        buttons: 0,
        x: 1,
        y: 1,
        wheel: 0,
    };
    send(&mut link, &key);
    send(&mut link, &mouse);
    let start = Instant::now();
    eventually("the key is released", || {
        let end = ["mouse 00 1 1 0".into(), "release".into()];
        lines(&record).ends_with(&end).then_some(())
    });
    assert!(start.elapsed() > Duration::from_secs(4));
    drop(link);
    role.ends();
}

/// It gets only counts and states, and shows its pages with whatever a web role says that was taken over.
#[test]
fn the_screen_role_survives_junk() {
    let mut role = Role::start("screen");
    for bytes in junk() {
        let mut link = role.link(ToRole::Screen);
        let _ = link.write_all(&bytes);
        let _ = link.shutdown(std::net::Shutdown::Write);
        assert!(is_closed(&mut link));
        assert!(role.runs(), "stopped by {bytes:?}\n{}", role.output.text());
    }
    let mut link = role.link(ToRole::Screen);
    let mut answer = [0; 5];
    link.read_exact(&mut answer).unwrap();
    // The length, and then that the display works.
    assert_eq!(answer, [2, 0, 0, 0, 0]);
    let mut works = [0];
    link.read_exact(&mut works).unwrap();
    assert_eq!(works, [1]);
    let log = role.dir.0.join("sim/sim-display.log");
    assert_eq!(lines(&log), ["on"]);
    // At the end it does not leave old words behind.
    role.control = None;
    eventually("the role ends", || (!role.runs()).then_some(()));
    assert_eq!(lines(&log), ["on", "off"]);
    role.ends();
}

#[test]
fn the_video_role_survives_junk() {
    let mut role = Role::start("video");
    for bytes in junk() {
        let mut link = role.link(ToRole::Video);
        let _ = link.write_all(&bytes);
        let _ = link.shutdown(std::net::Shutdown::Write);
        assert!(is_closed(&mut link));
        assert!(role.runs(), "stopped by {bytes:?}\n{}", role.output.text());
    }
    let mut link = role.link(ToRole::Video);
    let mut bytes = Vec::new();
    encode(&ToVideo::Start, &mut bytes);
    link.write_all(&bytes).unwrap();
    let mut inbox = Inbox::<FromVideo>::default();
    let mut pictures = 0;
    while pictures < 5 {
        assert!(inbox.fill(&mut link).unwrap());
        while let Some(m) = inbox.next().unwrap() {
            pictures += u32::from(matches!(m, FromVideo::Picture(_)));
        }
    }
    role.ends();
}

#[tokio::test]
async fn the_web_role_survives_a_hostile_video_role() {
    let mut role = Role::start("web");
    let address = role
        .output
        .wait("web: listening on https://")
        .parse()
        .unwrap();
    for (n, bytes) in junk().into_iter().enumerate() {
        let mut link = role.link(if n % 2 == 0 {
            ToRole::Video
        } else {
            ToRole::Input
        });
        let _ = link.write_all(&bytes);
        drop(link);
    }
    assert!(role.runs(), "{}", role.output.text());
    let mut client = Client {
        address,
        cookie: None,
    };
    assert_eq!(
        client.call("GET", "/api/state", None).await.0,
        StatusCode::OK
    );
    role.ends();
}
