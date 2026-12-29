//! `gluur test-video`: checks the video role on a real board. It starts the role as `gluur run` does, takes the place of the web role
//! and writes what it finds, one line per check. It always ends by itself.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::time::{Duration, Instant};

use gluur_core::handoff::{self, FromVideoRole, ToRole};
use gluur_core::link::{self, Inbox};
use gluur_core::steps;
use gluur_core::video::{FromVideo, Picture, Quality, Signal, ToVideo};
use rustix::event::{PollFd, PollFlags, Timespec, poll};

use crate::{Options, start};

/// How long the role may take to end.
const PATIENCE: Duration = Duration::from_secs(30);
/// A sample is at most this large.
const SAMPLE: usize = 20 * 1024 * 1024;

struct Role {
    child: Child,
    control: Option<OwnedFd>,
    socket: UnixStream,
    inbox: Inbox<FromVideo>,
    signal: Signal,
}

impl Role {
    fn start(options: &Options) -> io::Result<Self> {
        let (child, control) = start::spawn("video", options, None)?;
        let (ours, theirs) = handoff::stream_pair()?;
        handoff::send_to_role(&control, ToRole::Video(theirs))?;
        let socket = UnixStream::from(ours);
        socket.set_read_timeout(Some(Duration::from_millis(100)))?;
        socket.set_write_timeout(Some(Duration::from_secs(1)))?;
        Ok(Role {
            child,
            control: Some(control),
            socket,
            inbox: Inbox::default(),
            signal: Signal::Unknown,
        })
    }

    fn tell(&mut self, m: ToVideo) -> io::Result<()> {
        link::send(&mut self.socket, &m)
    }

    /// The next picture before `end`. `None`: there was none.
    fn picture(&mut self, end: Instant) -> io::Result<Option<Picture>> {
        while Instant::now() < end {
            match self
                .inbox
                .next()
                .map_err(|e| io::Error::other(e.to_string()))?
            {
                Some(FromVideo::Picture(p)) => return Ok(Some(p)),
                Some(FromVideo::Small(_) | FromVideo::Sent(_)) => {}
                Some(FromVideo::Signal(s)) => {
                    say!("info  signal: {s:?}");
                    self.signal = s;
                }
                None => match self.inbox.fill(&mut self.socket) {
                    Ok(true) => {}
                    Ok(false) => return Err(io::Error::other("the video role closed the link")),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(e) => return Err(e),
                },
            }
        }
        Ok(None)
    }

    /// Lets the role end as it does when the device is switched off.
    fn end(&mut self) -> io::Result<(bool, Duration)> {
        let began = Instant::now();
        self.control = None;
        while began.elapsed() < PATIENCE {
            if let Some(status) = self.child.try_wait()? {
                return Ok((status.success(), began.elapsed()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok((false, began.elapsed()))
    }

    /// Memory of the role in kB, and the processor time it used.
    fn usage(&self) -> (String, Duration) {
        let read = |f| {
            std::fs::read_to_string(format!("/proc/{}/{f}", self.child.id())).unwrap_or_default()
        };
        let status = read("status");
        let memory = status
            .lines()
            .filter(|l| l.starts_with("VmRSS") || l.starts_with("RssAnon"));
        let memory: Vec<String> = memory
            .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
            .collect();
        let stat = read("stat");
        // After the name, which may contain anything: user and system time are the 12th and 13th field.
        let fields: Vec<&str> = stat
            .rsplit(')')
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect();
        let ticks: u64 = fields
            .iter()
            .skip(11)
            .take(2)
            .filter_map(|f| f.parse::<u64>().ok())
            .sum();
        let per_second = rustix::param::clock_ticks_per_second();
        (
            memory.join(", "),
            Duration::from_millis(ticks * 1000 / per_second),
        )
    }
}

impl Drop for Role {
    fn drop(&mut self) {
        // Never kill it: capture has to stop in order, or the board may stop with it.
        if !matches!(self.end(), Ok((true, _))) {
            say!("info  the video role had an error or still runs; it is left alone, not killed");
        }
    }
}

#[derive(Default)]
struct Report {
    failed: u32,
}

impl Report {
    fn check(&mut self, ok: bool, text: &str) -> bool {
        say!("{} {text}", if ok { "ok   " } else { "FAIL " });
        self.failed += u32::from(!ok);
        ok
    }
}

/// The kinds of the H.264 units in a picture, and the profile, limits and level in its settings.
fn units(data: &[u8]) -> (Vec<u8>, Option<[u8; 3]>) {
    let starts = data.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]);
    let units: Vec<&[u8]> = starts
        .map(|(i, _)| &data[i + 3..])
        .filter(|u| !u.is_empty())
        .collect();
    let settings = units
        .iter()
        .find(|u| u[0] & 0x1f == 7)
        .and_then(|u| u.get(1..4)?.try_into().ok());
    (units.iter().map(|u| u[0] & 0x1f).collect(), settings)
}

/// Returns whether everything was right.
pub fn run(options: &Options, seconds: u64) -> io::Result<bool> {
    crate::record("test-video", options)?;
    start::folders(options)?;
    let mut r = Report::default();
    let result = test(options, seconds, &mut r);
    if let Err(e) = &result {
        r.check(false, &format!("the test stopped: {e}"));
    }
    say!(
        "result: {}",
        if r.failed == 0 {
            "PASS".into()
        } else {
            format!("FAIL ({})", r.failed)
        }
    );
    Ok(r.failed == 0)
}

fn test(options: &Options, seconds: u64, r: &mut Report) -> io::Result<()> {
    say!(
        "info  board {}, {} pictures/s and {} kbit/s wanted",
        options.board,
        options.rate.fps,
        options.rate.kbps
    );
    let mut role = Role::start(options)?;

    let began = Instant::now();
    role.tell(ToVideo::Start)?;
    let first = role.picture(began + Duration::from_secs(15))?;
    let text = format!("first picture after {} ms", began.elapsed().as_millis());
    let Some(first) = first else {
        r.check(false, "no picture within 15 s");
        let control = role.control.as_ref().unwrap();
        let mut fds = [PollFd::new(control, PollFlags::IN)];
        if poll(&mut fds, Some(&Timespec::default()))? > 0
            && let Some(FromVideoRole::Again(next)) = handoff::receive_from_video(control)?
        {
            say!(
                "info  the computer may use another screen size: the server would try {} now",
                next.size
            );
        }
        return end(&mut role, r);
    };
    r.check(first.complete, &text);
    let (kinds, settings) = units(&first.data);
    let whole = [7, 8, 5].iter().all(|k| kinds.contains(k));
    r.check(
        whole,
        &format!(
            "the first picture is complete: {} bytes, units {kinds:?}",
            first.data.len()
        ),
    );
    say!("info  H.264 profile, limits, level: {settings:02x?}");

    // Pictures for some time.
    let mut sample = File::create(options.state.join("sample.h264"))?;
    let (mut bytes, mut largest, mut complete, mut count) = (0, 0, 0, 0u32);
    let (mut gap, mut last) = (Duration::ZERO, first.time);
    let (_, busy) = role.usage();
    let from = Instant::now();
    let mut stored = first.data.len();
    sample.write_all(&first.data)?;
    while let Some(p) = role.picture(from + Duration::from_secs(seconds))? {
        count += 1;
        bytes += p.data.len();
        largest = largest.max(p.data.len());
        complete += u32::from(p.complete);
        gap = gap.max(Duration::from_micros(p.time.saturating_sub(last)));
        last = p.time;
        if stored + p.data.len() <= SAMPLE {
            stored += p.data.len();
            sample.write_all(&p.data)?;
        } else {
            stored = SAMPLE;
        }
    }
    let time = from.elapsed().as_secs_f64();
    let rate = f64::from(count) / time;
    let (memory, busy_now) = role.usage();
    say!(
        "info  {count} pictures in {time:.1} s, {complete} complete, {stored} bytes stored in sample.h264"
    );
    say!(
        "info  {:.0} kbit/s, largest picture {largest} bytes, longest gap {} ms",
        bytes as f64 / 125.0 / time,
        gap.as_millis()
    );
    say!(
        "info  video role: {memory}, {:.1}% of the processor",
        100.0 * (busy_now - busy).as_secs_f64() / time
    );
    let wanted = match role.signal {
        Signal::Active { fps, .. } => f64::from(fps),
        Signal::None | Signal::Unknown | Signal::Unusable(_) => 0.0,
    };
    r.check(wanted > 0.0, "the board reports a signal");
    r.check(
        rate > wanted * 0.9 && rate < wanted * 1.1,
        &format!("{rate:.1} pictures/s, {wanted} expected"),
    );

    // A new viewer needs a complete picture soon.
    let asked = Instant::now();
    role.tell(ToVideo::Keyframe)?;
    let mut waited = None;
    while let Some(p) = role.picture(asked + Duration::from_secs(3))? {
        if p.complete {
            waited = Some(asked.elapsed());
            break;
        }
    }
    let text = waited.map_or("no".into(), |w| format!("after {} ms a", w.as_millis()));
    // With few pictures per second it takes until the next one.
    let soon = Duration::from_millis(250).max(Duration::from_secs(2) / options.rate.fps);
    r.check(
        waited.is_some_and(|w| w < soon),
        &format!("{text} complete picture when asked"),
    );

    for _ in 0..options.trial.map_or(1, |t| t.again) {
        // Nobody watches, and then somebody does.
        steps::mark("stop");
        role.tell(ToVideo::Stop)?;
        std::thread::sleep(Duration::from_millis(500));
        while role
            .picture(Instant::now() + Duration::from_millis(200))?
            .is_some()
        {}
        steps::mark("start again");
        let again = Instant::now();
        role.tell(ToVideo::Start)?;
        let p = role.picture(again + Duration::from_secs(5))?;
        let text = format!(
            "after a stop, a complete picture in {} ms",
            again.elapsed().as_millis()
        );
        r.check(p.is_some_and(|p| p.complete), &text);
    }
    if options.choice && options.trial.is_none() {
        for q in [Quality::Smooth, Quality::Slow, Quality::Sharp] {
            steps::mark("another quality");
            choose(&mut role, r, q, Duration::from_secs(seconds.min(5)))?;
        }
    }
    end(&mut role, r)
}

/// Changes the quality while somebody watches.
fn choose(role: &mut Role, r: &mut Report, q: Quality, time: Duration) -> io::Result<()> {
    let name = q.name();
    let asked = Instant::now();
    role.tell(ToVideo::Quality(q))?;
    // The role says the new rate before the first picture that has it.
    let new = |s| matches!(s, Signal::Active { fps, .. } if u32::from(fps) == q.rate().fps);
    let mut waited = None;
    while let Some(p) = role.picture(asked + Duration::from_secs(3))? {
        // A computer that sends fewer pictures than that keeps its own rate.
        if p.complete && (new(role.signal) || q == Quality::Smooth) {
            waited = Some(asked.elapsed());
            break;
        }
    }
    let Some(waited) = waited else {
        r.check(false, &format!("{name}: no complete picture within 3 s"));
        return Ok(());
    };
    let (mut count, mut bytes, from) = (0u32, 0, Instant::now());
    while let Some(p) = role.picture(from + time)? {
        count += 1;
        bytes += p.data.len();
    }
    let seconds = from.elapsed().as_secs_f64();
    let rate = f64::from(count) / seconds;
    let wanted = match role.signal {
        Signal::Active { fps, .. } => f64::from(fps),
        Signal::None | Signal::Unknown | Signal::Unusable(_) => 0.0,
    };
    r.check(
        wanted > 0.0 && (rate - wanted).abs() < wanted * 0.1 + 1.0,
        &format!(
            "{name}: a complete picture after {} ms, then {rate:.1} pictures/s, {wanted} expected, and {:.0} kbit/s",
            waited.as_millis(),
            bytes as f64 / 125.0 / seconds
        ),
    );
    Ok(())
}

fn end(role: &mut Role, r: &mut Report) -> io::Result<()> {
    steps::mark("let the video role end");
    let (ok, time) = role.end()?;
    r.check(
        ok,
        &format!("the video role ended by itself in {} ms", time.as_millis()),
    );
    if let Ok(pools) = std::fs::read_to_string("/proc/cvitek/vb") {
        r.check(
            pools.contains("not inited"),
            "all video memory is free again",
        );
    }
    Ok(())
}
