//! A server that accepts updates, and updates for it. The key is made for the tests and belongs to nobody.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, OnceLock};

use board_sim::systems;
use gluur_client::Client;
use gluur_update::package::{PublicKey, finish, to_sign};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P384_SHA384_FIXED_SIGNING, EcdsaKeyPair, KeyPair};

use crate::common::{self, Dir, Output, PROGRAM, Server, eventually};

/// Made anew for each run.
static KEYS: LazyLock<[EcdsaKeyPair; 3]> = LazyLock::new(|| {
    std::array::from_fn(|_| {
        let (kind, random) = (&ECDSA_P384_SHA384_FIXED_SIGNING, SystemRandom::new());
        let k = EcdsaKeyPair::generate_pkcs8(kind, &random).unwrap();
        EcdsaKeyPair::from_pkcs8(kind, k.as_ref(), &random).unwrap()
    })
});

fn public(n: usize) -> PublicKey {
    KEYS[n].public_key().as_ref().try_into().unwrap()
}

/// The device knows the keys 0 and 1, but not 2.
pub fn signed(version: &str, board: &str, program: &[u8], by: usize) -> Vec<u8> {
    retiring(version, board, program, by, &[])
}

pub fn retiring(
    version: &str,
    board: &str,
    program: &[u8],
    by: usize,
    retires: &[usize],
) -> Vec<u8> {
    let files = [("gluur".to_owned(), program.to_vec())];
    let retires: Vec<_> = retires.iter().map(|n| public(*n)).collect();
    let version = version.parse().unwrap();
    let list = to_sign(version, None, &[board.to_owned()], &files, &retires).unwrap();
    let signature = KEYS[by].sign(&SystemRandom::new(), &list).unwrap();
    finish(&list, signature.as_ref().try_into().unwrap(), &files).unwrap()
}

/// The program under test without its debug information, which alone is larger than an update may be.
pub fn program() -> &'static [u8] {
    static ONCE: OnceLock<Vec<u8>> = OnceLock::new();
    ONCE.get_or_init(|| {
        let dir = Dir::new();
        let small = dir.0.join("gluur");
        let mut strip = Command::new("strip");
        let done = strip.arg("-o").arg(&small).arg(PROGRAM).status();
        assert!(done.unwrap().success());
        std::fs::read(small).unwrap()
    })
}

pub fn update(version: &str) -> Vec<u8> {
    signed(version, "sim", program(), 0)
}

/// An update with a whole system. Its server is this program, which says that it has the version `server`.
pub fn system(version: &str, server: &str, board: &str, parts: [Vec<u8>; 2], by: usize) -> Vec<u8> {
    let [kernel, image] = parts;
    let files = [("kernel".to_owned(), kernel), ("system".to_owned(), image)];
    let (version, server) = (version.parse().unwrap(), server.parse().unwrap());
    let list = to_sign(server, Some(version), &[board.to_owned()], &files, &[]).unwrap();
    let signature = KEYS[by].sign(&SystemRandom::new(), &list).unwrap();
    finish(&list, signature.as_ref().try_into().unwrap(), &files).unwrap()
}

/// A good one, of which the server is this program.
pub fn parts(version: &str, program: &[u8]) -> [Vec<u8>; 2] {
    [systems::kernel(), systems::image(version, program)]
}

pub struct Device {
    pub server: Server,
    pub versions: Dir,
    /// The simulated card, if it has two systems.
    pub card: Option<Dir>,
    options: Vec<String>,
}

impl Device {
    pub fn start(trial: &str) -> Self {
        Self::new(trial, None, None, "sim", &[])
    }

    /// With more options, and with two systems or one.
    pub fn with(two: bool, more: &[&str]) -> Self {
        let card = two.then(|| Self::card("1.0.0"));
        Self::new("60", card, None, "sim", more)
    }

    fn card(system: &str) -> Dir {
        let card = Dir::new();
        systems::make(&card.0, system, program()).unwrap();
        systems::boot(&card.0).unwrap();
        card
    }

    /// With two systems. The version of the first is 1.0.0.
    pub fn with_systems(trial: &str) -> Self {
        Self::with_card(trial, None, "sim", "1.0.0")
    }

    /// With two systems, and a site for the list of updates.
    pub fn looking(site: &str) -> Self {
        Self::with_card("60", Some(site), "sim", "1.0.0")
    }

    /// The same with this version of the first system.
    pub fn looking_with(site: &str, system: &str) -> Self {
        Self::with_card("60", Some(site), "sim", system)
    }

    pub fn with_systems_for(board: &str) -> Self {
        Self::with_card("60", None, board, "1.0.0")
    }

    fn with_card(trial: &str, site: Option<&str>, board: &str, system: &str) -> Self {
        Self::new(trial, Some(Self::card(system)), site, board, &[])
    }

    fn new(trial: &str, card: Option<Dir>, site: Option<&str>, board: &str, more: &[&str]) -> Self {
        let versions = Dir::new();
        let public =
            [0, 1].map(|n| -> String { public(n).iter().map(|b| format!("{b:02x}")).collect() });
        // A fixed port, because the browser must find the next version too.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = port.local_addr().unwrap().to_string();
        drop(port);
        let mut options = vec![
            "--versions",
            versions.0.to_str().unwrap(),
            "--update-key",
            &public[0],
            "--update-key",
            &public[1],
            "--trial-time",
            trial,
            "--listen",
            &listen,
            "--board",
            board,
        ];
        if let Some(s) = site {
            options.extend(["--look-instead", s]);
        }
        options.extend(more);
        let mut program = PathBuf::from(PROGRAM);
        if let Some(c) = &card {
            options.extend(["--systems", c.0.to_str().unwrap()]);
            program = systems::program_file(&c.0);
        }
        let server = Server::with_program(&program, &options);
        let options = options.into_iter().map(str::to_owned).collect();
        Device {
            server,
            versions,
            card,
            options,
        }
    }

    /// Waits until the server has asked for a restart of the device, and does it. From now on only the new output counts.
    pub fn restarts(&mut self) {
        let card = &self.card.as_ref().unwrap().0;
        let options: Vec<_> = self.options.iter().map(String::as_str).collect();
        self.server
            .next(&systems::program_file(card), &options, || {
                assert!(systems::restart_file(card).exists());
                systems::boot(card).unwrap();
            });
    }

    /// The power is gone, and comes back. The program for the next start is another one if the boot loader takes another system.
    pub fn power_cut(&mut self) {
        let card = self.card.as_ref().unwrap().0.clone();
        self.server.kill();
        systems::boot(&card).unwrap();
        let options: Vec<_> = self.options.iter().map(String::as_str).collect();
        self.server
            .start_again(&systems::program_file(&card), &options);
    }

    /// The same for a device with one system.
    pub fn start_again(&mut self) {
        self.server.kill();
        let options: Vec<_> = self.options.iter().map(String::as_str).collect();
        self.server.start_again(PROGRAM.as_ref(), &options);
    }

    /// Only the server is killed, and starts again.
    pub fn server_cut(&mut self) {
        let program = systems::program_file(&self.card.as_ref().unwrap().0);
        self.server.kill();
        let options: Vec<_> = self.options.iter().map(String::as_str).collect();
        self.server.start_again(&program, &options);
    }

    fn spawn(&self, program: &Path) -> (Child, Output) {
        let mut child = Command::new(program)
            .args(["run", "--state"])
            .arg(&self.server.dir.0)
            .args(&self.options)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let output = Output::default();
        output.follow(child.stderr.take().unwrap());
        (child, output)
    }

    /// Starts it, waits only until it prints this, and cuts the power again.
    pub fn begins(&self, line: &str) {
        let (mut child, output) = self.spawn(PROGRAM.as_ref());
        output.wait(line);
        child.kill().unwrap();
        child.wait().unwrap();
    }

    /// The new system starts, but its server cannot get ready, because its port is taken. The device goes back.
    pub fn restarts_in_vain(&mut self, during: impl FnOnce(&Path)) {
        let address = self.server.address;
        let taken = move || std::net::TcpListener::bind(address).unwrap();
        self.gives_up(taken, during, drop);
    }

    /// The same because of something else, which is right again afterwards.
    pub fn restarts_without(&mut self, damage: impl FnOnce(), repair: impl FnOnce()) {
        self.gives_up(damage, |_| {}, |()| repair());
    }

    fn gives_up<T>(
        &mut self,
        damage: impl FnOnce() -> T,
        during: impl FnOnce(&Path),
        repair: impl FnOnce(T),
    ) {
        let card = self.card.as_ref().unwrap().0.clone();
        let boot = || {
            assert!(systems::restart_file(&card).exists());
            systems::boot(&card).unwrap();
        };
        let old = &mut self.server.child;
        eventually("the server ends", || old.try_wait().unwrap());
        let damaged = damage();
        boot();
        let program = systems::program_file(&card);
        let (mut child, output) = self.spawn(&program);
        output.wait("start: the web role ended");
        during(&program);
        eventually("the new system gives up", || child.try_wait().unwrap());
        repair(damaged);
        assert!(!output.text().contains("works and stays"));
        boot();
        let options: Vec<_> = self.options.iter().map(String::as_str).collect();
        self.server
            .start_again(&systems::program_file(&card), &options);
    }

    /// Starts the server after its end. It gets ready only after `before`, because its port is taken until then.
    pub fn starts_after(&mut self, before: impl FnOnce()) {
        // The roles of a server that was killed end a moment later.
        let port = eventually("the port is free", || {
            std::net::TcpListener::bind(self.server.address).ok()
        });
        let program = match &self.card {
            Some(c) => systems::program_file(&c.0),
            None => PROGRAM.into(),
        };
        (self.server.child, self.server.output) = self.spawn(&program);
        self.server.output.wait("start: the web role ended");
        before();
        drop(port);
        self.server.output.wait("web: listening on https://");
    }

    /// Waits until this line was printed so often.
    pub fn says(&self, line: &str, times: usize) {
        eventually(&format!("{times} times \"{line}\""), || {
            let n = self
                .server
                .output
                .text()
                .lines()
                .filter(|l| l.contains(line))
                .count();
            (n >= times).then_some(())
        });
    }

    /// Waits for the n-th start of the server.
    pub fn runs(&self, times: usize) {
        self.says("web: listening on https://", times);
    }

    pub async fn login(&self) -> Client {
        common::other(&self.server).await
    }
}
