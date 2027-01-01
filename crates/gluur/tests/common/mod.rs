//! Runs the real program and talks to it like a browser.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use gluur_client::{Client, Page, text};
use hyper::StatusCode;
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

pub const PASSWORD: &str = "a good password";
pub const PROGRAM: &str = env!("CARGO_BIN_EXE_gluur");

/// A folder that is removed at the end.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("gluur-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Collects what a process prints.
#[derive(Clone, Default)]
pub struct Output(Arc<Mutex<String>>);

impl Output {
    pub fn follow(&self, from: impl Read + Send + 'static) {
        let all = self.0.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(from).lines().map_while(Result::ok) {
                let mut all = all.lock().unwrap();
                all.push_str(&line);
                all.push('\n');
            }
        });
    }

    pub fn text(&self) -> String {
        self.0.lock().unwrap().clone()
    }

    /// The rest of the last line that begins with `start`.
    pub fn wait(&self, start: &str) -> String {
        eventually(&format!("a line \"{start}\""), || {
            self.text()
                .lines()
                .rev()
                .find_map(|l| l.strip_prefix(start))
                .map(str::to_owned)
        })
    }
}

/// Tries again and again, for a while.
pub fn eventually<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(t) = f() {
            return t;
        }
        assert!(Instant::now() < end, "did not happen: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct Server {
    pub child: Child,
    pub dir: Dir,
    pub output: Output,
    pub address: SocketAddr,
}

impl Server {
    pub fn start() -> Self {
        Self::with(&[])
    }

    /// With more options.
    pub fn with(options: &[&str]) -> Self {
        Self::with_program(Path::new(PROGRAM), options)
    }

    /// Another program than the one under test.
    pub fn with_program(program: &Path, options: &[&str]) -> Self {
        let dir = Dir::new();
        let (child, output, address) = Self::begin(program, &dir, options);
        Server {
            child,
            dir,
            output,
            address,
        }
    }

    /// With a folder that a test has prepared.
    pub fn in_folder(dir: Dir, options: &[&str]) -> Self {
        let (child, output, address) = Self::begin(PROGRAM.as_ref(), &dir, options);
        Server {
            child,
            dir,
            output,
            address,
        }
    }

    /// Kills the server, as in a power cut, and starts it again with the same state.
    pub fn restart(&mut self, options: &[&str]) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        (self.child, self.output, self.address) = Self::begin(PROGRAM.as_ref(), &self.dir, options);
    }

    /// Waits until the server ends by itself, does `between`, and starts this program with the same state.
    pub fn next(&mut self, program: &Path, options: &[&str], between: impl FnOnce()) {
        let done = eventually("the server ends", || self.child.try_wait().unwrap());
        assert!(done.success(), "{done}");
        between();
        (self.child, self.output, self.address) = Self::begin(program, &self.dir, options);
    }

    /// Starts it after [`Self::kill`].
    pub fn start_again(&mut self, program: &Path, options: &[&str]) {
        (self.child, self.output, self.address) = Self::begin(program, &self.dir, options);
    }

    /// A role that a test stopped cannot end by itself, and would stay there for ever.
    fn wake(&self) {
        for pid in ["web", "video", "input", "drive"]
            .iter()
            .filter_map(|r| self.role(r))
        {
            let pid = Pid::from_raw(pid as i32).unwrap();
            let _ = kill_process(pid, Signal::CONT);
        }
    }

    /// The power is gone.
    pub fn kill(&mut self) {
        self.wake();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// What the image does before the server starts, with this gluur.toml on the card or none. The exit code.
    pub fn import(&self, config: Option<&str>) -> Option<i32> {
        let card = self.dir.0.join("card");
        std::fs::create_dir_all(&card).unwrap();
        let file = card.join("gluur.toml");
        match config {
            Some(c) => std::fs::write(&file, c).unwrap(),
            None => drop(std::fs::remove_file(&file)),
        }
        let mut c = Command::new(PROGRAM);
        c.args(["import-config", "--from"]).arg(&card);
        c.arg("--state").arg(&self.dir.0);
        c.arg("--system-out").arg(self.dir.0.join("system"));
        c.output().unwrap().status.code()
    }

    fn begin(program: &Path, dir: &Dir, options: &[&str]) -> (Child, Output, SocketAddr) {
        let mut command = Command::new(program);
        command
            .args([
                "run",
                "--board",
                "sim",
                "--listen",
                "127.0.0.1:0",
                "--state",
            ])
            .arg(&dir.0)
            .args(options)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Another test may just have started a process that still has this program open for writing.
        let mut child = eventually("the program starts", || match command.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => None,
            c => Some(c.unwrap()),
        });
        let output = Output::default();
        output.follow(child.stdout.take().unwrap());
        output.follow(child.stderr.take().unwrap());
        let address = output.wait("web: listening on https://").parse().unwrap();
        (child, output, address)
    }

    /// The size that the simulated computer uses, see `board_sim::size_file`. In one step, so that nobody reads half of it.
    pub fn size(&self, text: &str) {
        use std::os::unix::fs::FileExt;
        let file = self.dir.0.join("sim/sim-size");
        let file = std::fs::OpenOptions::new().write(true).open(file).unwrap();
        file.write_all_at(format!("{text:<31}\n").as_bytes(), 0)
            .unwrap();
    }

    /// Turns the simulated computer `on ` or `off`. `nap`: it sleeps until a key comes, `zzz`: longer.
    pub fn computer(&self, state: &str) {
        std::fs::write(self.dir.0.join("sim/sim-computer"), state).unwrap();
    }

    /// The board in the supply of the simulated computer, see `board_sim::SimSupply`. Nothing: there is none.
    pub fn supply(&self, state: &str) {
        std::fs::write(self.dir.0.join("sim/sim-supply"), state).unwrap();
    }

    /// How the simulated computer treats Caps Lock, see `board_sim::lights_file`.
    pub fn lights(&self, word: &str) {
        std::fs::write(self.dir.0.join("sim/sim-lights"), word).unwrap();
    }

    /// What the simulated screen does, see `board_sim::screen_file`.
    pub fn screen(&self, kind: &str) {
        std::fs::write(self.dir.0.join("sim/sim-screen"), kind).unwrap();
    }

    /// What the simulated keyboard and mouse received.
    pub fn record(&self) -> String {
        std::fs::read_to_string(self.dir.0.join("sim/sim-input.log")).unwrap_or_default()
    }

    /// The same without the lines that only let go of everything.
    pub fn typed(&self) -> Vec<String> {
        let record = self.record();
        let lines = record.lines().filter(|l| *l != "release");
        lines.map(str::to_owned).collect()
    }

    /// What happened to the simulated power and reset buttons.
    pub fn power(&self) -> Vec<String> {
        lines(&self.dir.0.join("sim/sim-power.log"))
    }

    /// What was in the simulated drive.
    pub fn drive(&self) -> Vec<String> {
        lines(&self.dir.0.join("sim/sim-drive.log"))
    }

    /// The process of a role. With updates there is one more process between it and the first one.
    pub fn role(&self, name: &str) -> Option<u32> {
        let parent = |pid: &str| {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            let line = status.lines().find_map(|l| l.strip_prefix("PPid:"))?;
            Some(line.trim().to_owned())
        };
        let me = self.child.id().to_string();
        std::fs::read_dir("/proc").unwrap().flatten().find_map(|e| {
            let pid = e.file_name().into_string().ok()?;
            let args = std::fs::read(e.path().join("cmdline")).ok()?;
            let mut args = args.split(|b| *b == 0).skip(1);
            let is_it = args.next()? == b"role" && args.next()? == name.as_bytes();
            let first = parent(&pid).filter(|_| is_it)?;
            let ours = first == me || parent(&first)? == me;
            ours.then(|| pid.parse().unwrap())
        })
    }

    pub fn client(&self) -> Client {
        Client {
            address: self.address,
            cookie: None,
        }
    }

    /// A client that did the setup.
    pub async fn owner(&self) -> Client {
        let mut c = self.client();
        let (status, _) = c.setup(PASSWORD).await;
        assert_eq!(status, StatusCode::OK);
        c
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.kill();
        if std::thread::panicking() {
            eprintln!("--- output of the server ---\n{}", self.output.text());
        }
    }
}

pub fn lines(file: &Path) -> Vec<String> {
    std::fs::read_to_string(file)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Reads until the server closes the page and returns the code.
pub async fn closed(page: &mut Page) -> u16 {
    let end = async {
        while let Some(m) = page.next().await {
            if let Ok(Message::Close(Some(c))) = m {
                return c.code.into();
            }
        }
        0
    };
    tokio::time::timeout(Duration::from_secs(10), end)
        .await
        .expect("still open")
}

/// Adds a user who may do this, and logs in as that user with [`PASSWORD`].
pub async fn user(admin: &mut Client, name: &str, rights: &[&str]) -> Client {
    let new = json!({ "name": name, "rights": rights, "secret": PASSWORD, "password": PASSWORD });
    let r = admin.call("POST", "/api/users", Some(new)).await;
    assert_eq!(r.0, StatusCode::OK, "{}", r.1);
    let mut c = Client {
        address: admin.address,
        cookie: None,
    };
    assert_eq!(c.login_as(name, PASSWORD).await.0, StatusCode::OK);
    c
}

/// Sends without looking whether the other side is still there.
pub async fn ask(page: &mut Page, m: Value) {
    let _ = page.send(Message::text(m.to_string())).await;
}

/// Waits until the page hears this about control and power.
pub async fn hears(page: &mut Page, what: &str, f: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let v = text(page, "control").await;
        if f(&v) {
            return v;
        }
        assert!(Instant::now() < end, "not heard: {what}; last: {v}");
    }
}

pub async fn has_control(page: &mut Page) {
    hears(page, "control", |v| v["mine"] == true && v["ready"] == true).await;
}

pub async fn other(server: &Server) -> Client {
    let mut c = server.client();
    assert_eq!(c.login(PASSWORD).await.0, StatusCode::OK);
    c
}

pub fn signal(server: &Server, role: &str, signal: Signal) -> u32 {
    // On a busy computer it may only just begin.
    let pid = eventually("the role runs", || server.role(role));
    kill_process(Pid::from_raw(pid as i32).unwrap(), signal).unwrap();
    pid
}

/// Long enough for everything that is on its way.
pub async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// What an authenticator app shows for this secret, RFC 6238. `later`: so many codes after the one of this moment.
pub fn code_of(secret: &str, later: u64) -> String {
    use ring::hmac;
    let (mut bits, mut have, mut key) = (0u32, 0, Vec::new());
    for c in secret.bytes() {
        let n = if c.is_ascii_digit() {
            c - b'2' + 26
        } else {
            c - b'A'
        };
        bits = bits << 5 | u32::from(n);
        have += 5;
        if have >= 8 {
            have -= 8;
            key.push((bits >> have) as u8);
        }
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let step = now.unwrap().as_secs() / 30 + later;
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, &key);
    let sum = hmac::sign(&key, &step.to_be_bytes());
    let at = usize::from(sum.as_ref()[19] & 15);
    let part: [u8; 4] = sum.as_ref()[at..at + 4].try_into().unwrap();
    format!(
        "{:06}",
        (u32::from_be_bytes(part) & 0x7fff_ffff) % 1_000_000
    )
}
