//! `gluur test-capture`: starts and stops the capture hardware many times, with and without an orderly end, to find out what stops a
//! board. Each holder of a device is a process of its own. Only the holders that a test kills on purpose are ever killed.

use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use board_sg2002::Trial;
use gluur_core::board::VideoSource;
use gluur_core::steps;

use crate::Options;
use crate::sandbox;

const TIMES: u32 = 50;
const PATIENCE: Duration = Duration::from_secs(30);

static END: AtomicBool = AtomicBool::new(false);

/// Tells the test that the device is in use now, and waits for its word to end.
fn ready(text: &str) {
    println!("ready {text}");
    std::thread::spawn(|| {
        let _ = io::stdin().read(&mut [0]);
        END.store(true, Ordering::Relaxed);
    });
}

fn wait_for_end() {
    while !END.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A process that holds one thing.
pub fn hold(what: &str, options: &Options) -> io::Result<()> {
    crate::record(what, options)?;
    sandbox::ignore_signals()?;
    // The second part is a memory pool or a time.
    let (what, number) = what.split_once(':').unwrap_or((what, "0"));
    let number: u32 = number.parse().map_err(io::Error::other)?;
    let Some(receiver) = board_sg2002::board(&options.board) else {
        // The simulated board has nothing to hold. This only tests the test.
        ready("0 60");
        wait_for_end();
        return Ok(());
    };
    let settings = board_sg2002::Settings {
        start: options.size,
        trial: Trial {
            shared: true,
            hasty: what == "hasty",
            early: what == "early",
            ..Trial::NONE
        },
        receiver,
        fps: options.rate.fps,
        kbps: options.rate.kbps,
        group: options.rate.group,
    };
    match what {
        "node" => {
            let node = board_sg2002::hold_capture_node()?;
            ready("");
            wait_for_end();
            drop(node);
        }
        "early" | "hasty" => {
            let mut v = board_sg2002::video(settings)?;
            // The first read of the counters takes about a second, so it is under way when capture ends.
            v.confined();
            std::thread::sleep(Duration::from_millis(number.into()));
            steps::mark("end at once");
            drop(v);
            ready("");
        }
        "capture" | "counted" => {
            let mut v = board_sg2002::video(settings)?;
            let mut fps = 0;
            v.confined();
            // To end before the first complete picture is a test of its own.
            let end = Instant::now() + Duration::from_secs(6);
            while !v.captured() {
                if Instant::now() > end {
                    return Err(io::Error::other("no picture was captured"));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if what == "counted" {
                let end = Instant::now() + Duration::from_secs(6);
                while fps == 0 && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(50));
                    fps = v.pictures_per_second();
                }
            }
            ready(&format!("{} {fps}", v.pool().unwrap_or(0)));
            wait_for_end();
            steps::mark("orderly end");
            drop(v);
        }
        "encoder" => {
            let mut v = board_sg2002::encoder(settings, number)?;
            let end = Instant::now() + Duration::from_secs(5);
            while v.next_picture(true, Duration::from_millis(100))?.is_none() {
                if Instant::now() > end {
                    return Err(io::Error::other("no picture"));
                }
            }
            ready("");
            while !END.load(Ordering::Relaxed) {
                v.next_picture(false, Duration::from_millis(100))?;
            }
            steps::mark("orderly end");
            drop(v);
        }
        _ => return Err(io::Error::other("nothing to hold")),
    }
    steps::mark("ended");
    Ok(())
}

struct Holder {
    what: String,
    child: Child,
    /// The holder ends when this closes.
    end: Option<ChildStdin>,
    /// What it said when it was ready.
    pool: u32,
    fps: u32,
}

impl Holder {
    fn start(what: &str, options: &Options) -> io::Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .args(["hold", what])
            .args(&options.given)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let end = child.stdin.take();
        let (tell, told) = mpsc::channel();
        if let Some(out) = child.stdout.take() {
            std::thread::spawn(move || {
                let mut line = String::new();
                let _ = BufReader::new(out).read_line(&mut line);
                let _ = tell.send(line);
            });
        }
        let line = told.recv_timeout(PATIENCE).unwrap_or_default();
        let mut words = line.split_whitespace();
        if words.next() != Some("ready") {
            // If it still runs, it ends by itself, because `end` closes now.
            return Err(io::Error::other(format!("{what} did not become ready")));
        }
        let mut number = || words.next().and_then(|w| w.parse().ok()).unwrap_or(0);
        Ok(Holder {
            what: what.into(),
            child,
            end,
            pool: number(),
            fps: number(),
        })
    }

    fn wait(&mut self) -> io::Result<std::process::ExitStatus> {
        let end = Instant::now() + PATIENCE;
        while Instant::now() < end {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = format!("{} does not end; it is left alone, not killed", self.what);
        Err(io::Error::other(text))
    }

    fn end(mut self) -> io::Result<()> {
        self.end = None;
        let status = self.wait()?;
        if !status.success() {
            return Err(io::Error::other(format!("{}: {status}", self.what)));
        }
        Ok(())
    }

    fn kill(mut self) -> io::Result<()> {
        steps::mark(format!("SIGKILL to {} {}", self.what, self.child.id()));
        self.child.kill()?;
        self.wait()?;
        steps::mark("it is gone");
        Ok(())
    }
}

/// Starts capture and ends it again, many times. No encoder.
fn capture(kill: bool, options: &Options) -> io::Result<()> {
    steps::mark("capture runs at all?");
    let first = Holder::start("counted", options)?;
    say!("info  the video input gets {} pictures/s", first.fps);
    let fps = first.fps;
    first.end()?;
    if fps == 0 {
        return Err(io::Error::other(
            "no pictures arrive, so this would test nothing",
        ));
    }
    for i in 1..=TIMES {
        steps::mark(format!("round {i} of {TIMES}"));
        let holder = Holder::start("capture", options)?;
        // At another moment of a picture each time.
        std::thread::sleep(Duration::from_millis(u64::from(i * 37 % 100)));
        if kill {
            holder.kill()?;
        } else {
            holder.end()?;
        }
    }
    say!("ok    {TIMES} times");
    if kill {
        steps::mark("a last orderly round, to clean up");
        Holder::start("capture", options)?.end()?;
    }
    Ok(())
}

fn encoder(options: &Options) -> io::Result<()> {
    let capture = Holder::start("capture", options)?;
    let encoder = format!("encoder:{}", capture.pool);
    for i in 1..=3 {
        steps::mark(format!("round {i} of 3"));
        let holder = Holder::start(&encoder, options)?;
        std::thread::sleep(Duration::from_millis(500 + 37 * i));
        holder.kill()?;
        steps::mark("a new encoder");
        Holder::start(&encoder, options)?.end()?;
        say!("ok    round {i}: the encoder works again after SIGKILL");
    }
    capture.end()
}

fn test(what: &str, options: &Options) -> io::Result<()> {
    match what {
        "orderly" => capture(false, options),
        "killed" => capture(true, options),
        "held-orderly" | "held-killed" => {
            let node = Holder::start("node", options)?;
            capture(what == "held-killed", options)?;
            node.end()
        }
        "encoder-killed" => encoder(options),
        "early" | "hasty" => {
            const ROUNDS: u32 = 22;
            for i in 0..ROUNDS {
                let after = i * 4 % 44;
                steps::mark(format!("round {} of {ROUNDS}: end after {after} ms", i + 1));
                Holder::start(&format!("{what}:{after}"), options)?.end()?;
            }
            say!("ok    {ROUNDS} times");
            Ok(())
        }
        _ => Err(io::Error::other("unknown test")),
    }
}

pub fn run(what: &str, options: &Options) -> io::Result<bool> {
    let result = test(what, options);
    if let Err(e) = &result {
        say!("FAIL  the test stopped: {e}");
    } else if let Ok(pools) = std::fs::read_to_string("/proc/cvitek/vb") {
        let free = pools.contains("not inited");
        say!(
            "{} all video memory is free again",
            if free { "ok   " } else { "FAIL " }
        );
        if !free {
            return Ok(false);
        }
    }
    say!("result: {}", if result.is_ok() { "PASS" } else { "FAIL" });
    Ok(result.is_ok())
}
