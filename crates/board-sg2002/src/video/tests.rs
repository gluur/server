use std::cell::RefCell;
use std::rc::Rc;

use super::*;
use crate::board;
use crate::counters::Source;
use crate::kernel::Logged;

/// Drivers that keep the few facts that matter and complain about a wrong order.
#[derive(Default)]
struct State {
    calls: Vec<String>,
    /// How often the pools were set up.
    pools: u32,
    config: Vec<u8>,
    scaler: bool,
    encoder: bool,
    running: bool,
    started: Option<Instant>,
    held: bool,
    pins: bool,
    /// The devices for capture that are open.
    open: Vec<Node>,
    capturing: bool,
    /// Stops without a start before them.
    extra_stops: u32,
    /// The device of the encoder is open.
    node: bool,
    /// The role has given up its rights.
    confined: bool,
    /// Pictures that wait: kind of the unit and its size.
    pictures: Vec<(u32, usize)>,
    /// The size of a block for the encoder, and where in a block it was filled.
    block: u32,
    filled: Vec<u32>,
    /// Memory cannot be filled.
    no_fill: bool,
    /// Pictures that the scaler gets and passes on, and what the encoder was created with: group, pictures from and to, kbit/s.
    rates: Vec<[u32; 6]>,
    /// The sizes in each request that has one.
    sizes: Vec<(&'static str, u32, u32)>,
    passed: [u32; 2],
    /// Fail this request.
    broken: Option<&'static str>,
}

impl State {
    /// Where the size is in each request. video-interface.md, 5.3 to 5.5 and 4.3.
    fn note_sizes(&mut self, r: Request, parts: &[Part<'_>]) {
        if parts.is_empty() {
            return;
        }
        let first = &*parts[0].bytes;
        let mut note = |b: &[u8], places: &[(usize, usize)]| {
            for (w, h) in places {
                self.sizes.push((r.name, get32(b, *w), get32(b, *h)));
            }
        };
        match r {
            GROUP_CREATE => note(first, &[(4, 8)]),
            OUT_SET => note(first, &[(8, 12)]),
            ENC_CREATE => note(first, &[(4, 8), (24, 28)]),
            VI_SET if parts.len() == 2 => {
                let b = &*parts[1].bytes;
                if get32(first, 0) == VI_SOURCE {
                    let v: Vec<u32> = b[12..28]
                        .chunks(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]).into())
                        .collect();
                    assert_eq!(v[2..4], [0, 0]);
                    for i in [0, 4, 6] {
                        self.sizes.push(("source", v[i], v[i + 1]));
                    }
                    return;
                }
                let step = get32(first, 4);
                if step == VI_DEVICE.0 {
                    note(b, &[(60, 72), (96, 100)]);
                } else if step == VI_CREATE_PIPE.0 {
                    note(b, &[(8, 12)]);
                } else if step == VI_CHANNEL.0 {
                    note(b, &[(0, 4)]);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Default)]
struct Fake(Rc<RefCell<State>>);

const MEMORY: u64 = 0x8c00_0000;

impl Kernel for Fake {
    fn open(&mut self, node: Node) -> Done {
        let mut s = self.0.borrow_mut();
        assert!(!s.confined, "nothing can be opened any more");
        s.node |= node == Node::Encoder;
        s.open.push(node);
        Ok(())
    }
    fn close(&mut self, node: Node) {
        let mut s = self.0.borrow_mut();
        if node == Node::Encoder {
            assert!(!s.encoder, "destroy the encoder first");
            s.node = false;
        }
        s.open.retain(|n| *n != node);
        if node == Node::Vi {
            assert!(!s.capturing, "capture still runs");
            let open: Vec<_> = s.open.iter().filter(|n| **n != Node::Encoder).collect();
            assert!(open.is_empty(), "this closes last, not before {open:?}");
        }
    }
    fn call(&mut self, r: Request, parts: &mut [Part<'_>]) -> Done {
        let mut s = self.0.borrow_mut();
        assert_eq!(
            parts.first().map_or(0, |p| p.bytes.len()),
            r.size,
            "{}",
            r.name
        );
        for i in 1..parts.len() {
            assert!(parts[i].at + 8 <= parts[i - 1].bytes.len());
        }
        assert!(r.node != Node::Encoder || s.node, "the encoder is closed");
        let fail = |n| Err(Fail::Status(r.name, 0xc007_8000 | n));
        s.calls.push(r.name.into());
        if s.broken == Some(r.name) {
            return fail(9);
        }
        s.note_sizes(r, parts);
        match r {
            POOLS => match get32(parts[0].bytes, 0) {
                POOL_CONFIG if s.pools == 0 => s.config = parts[1].bytes.to_vec(),
                POOL_READ_CONFIG => parts[1].bytes.copy_from_slice(&s.config),
                POOL_INIT => s.pools += 1,
                POOL_RELEASE_ALL => {
                    assert!(!s.encoder && !s.scaler, "memory freed while in use");
                    assert!(!s.confined || !s.node, "the encoder is still open");
                    s.pools = s
                        .pools
                        .checked_sub(1)
                        .expect("released more often than set up");
                }
                POOL_CREATE => {
                    assert!(s.pools > 0);
                    s.block = get32(parts[1].bytes, 0);
                    put32(parts[1].bytes, 44, 3);
                    put64(parts[1].bytes, 48, MEMORY);
                }
                _ => {}
            },
            GROUP_CREATE if s.scaler => return fail(EXISTS),
            GROUP_CREATE => s.scaler = true,
            GROUP_DESTROY => s.scaler = false,
            VI_SET if get32(parts[0].bytes, 4) == VI_ENABLE_CHANNEL.0 => s.capturing = true,
            VI_SET if get32(parts[0].bytes, 4) == VI_DISABLE_CHANNEL.0 => {
                s.extra_stops += u32::from(!s.capturing);
                s.capturing = false;
            }
            VI_SET if get32(parts[0].bytes, 4) == VI_CREATE_PIPE.0 => {
                assert!(s.pins, "pins come first")
            }
            OUT_SET => {
                s.passed = [get32(parts[0].bytes, 24), get32(parts[0].bytes, 28)];
                assert!(s.passed[1] <= s.passed[0], "the driver refuses that");
            }
            ENC_CREATE => {
                let b = &parts[0].bytes;
                let [from, to] = s.passed;
                let made = [
                    from,
                    to,
                    get32(b, 68),
                    get32(b, 76),
                    get32(b, 80),
                    get32(b, 84),
                ];
                s.rates.push(made);
                s.encoder = true;
            }
            _ if r.node == Node::Encoder && !s.encoder => return fail(NO_OBJECT),
            ENC_DESTROY => (s.encoder, s.running, s.held) = (false, false, false),
            ENC_SET_RATE => assert!(!s.running, "too late for this"),
            ENC_GET_RATE => {
                put32(parts[0].bytes, 228, 51);
                put32(parts[0].bytes, 236, 51);
            }
            ENC_START => (s.running, s.started) = (true, Some(Instant::now())),
            // The real one waits without end then, if the worker has not begun.
            ENC_STOP if s.running => {
                let since = s.started.unwrap().elapsed();
                assert!(since.as_millis() >= 50, "a stop too soon: {since:?}");
            }
            ENC_GET_PICTURE => {
                assert!(s.running && !s.held, "the picture before was not released");
                let since = s.started.unwrap().elapsed();
                assert!(since.as_millis() >= 50, "too soon: {since:?}");
                if s.pictures.is_empty() {
                    return fail(NOTHING_YET);
                }
                let (kind, size) = s.pictures.remove(0);
                s.held = true;
                put32(parts[1].bytes, 8, 2);
                for (i, (kind, size)) in [(7, size.min(10)), (kind, size)].into_iter().enumerate() {
                    let b = &mut parts[2].bytes[i * PACK..];
                    put64(b, 0, MEMORY);
                    put32(b, 16, if size == 0 { 0 } else { size as u32 + 4 });
                    put32(b, 40, if size == 0 { 0 } else { 4 });
                    put32(b, 36, kind);
                }
            }
            ENC_RELEASE_PICTURE => {
                assert!(s.held);
                s.held = false;
            }
            _ => {}
        }
        Ok(())
    }
    fn copy(&mut self, address: u64, length: usize, to: &mut Vec<u8>) -> Done {
        assert!(length > 0, "the real one refuses that");
        assert_eq!(address, MEMORY + 4);
        assert!(self.0.borrow().held, "read after the release");
        to.resize(to.len() + length, 7);
        Ok(())
    }
    fn fill(&mut self, address: u64, length: usize, byte: u8) -> Done {
        assert!(length > 0, "the real one refuses that");
        assert!(!self.0.borrow().confined, "nothing can be opened any more");
        if self.0.borrow().no_fill {
            return Err(Fail::Io("memory", io::ErrorKind::PermissionDenied.into()));
        }
        let at = (address - MEMORY) as u32;
        let mut s = self.0.borrow_mut();
        let block = s.block;
        // From the end of the picture to the end of one of the two blocks.
        assert!(byte == 0x80 && [block, 2 * block].contains(&(at + length as u32)));
        s.filled.push(at % block);
        Ok(())
    }
    fn set_pins(&mut self) -> Done {
        assert!(!self.0.borrow().confined, "nothing can be opened any more");
        assert!(
            self.0.borrow().calls.iter().any(|c| c == MIPI[4].name),
            "receiver first"
        );
        self.0.borrow_mut().pins = true;
        Ok(())
    }
    fn has_pools(&self) -> Option<bool> {
        assert!(!self.0.borrow().confined, "nothing can be opened any more");
        Some(self.0.borrow().pools > 0)
    }
}

const WAIT: Duration = Duration::from_millis(20);

fn start(fake: &Fake) -> (Result<Video, Fail>, Counters) {
    start_with(fake, Trial::NONE)
}

fn start_with(fake: &Fake, trial: Trial) -> (Result<Video, Fail>, Counters) {
    start_for(fake, trial, None)
}

fn start_for(fake: &Fake, trial: Trial, start: Option<Next>) -> (Result<Video, Fail>, Counters) {
    let counters = Counters::default();
    let settings = Settings {
        start,
        trial,
        receiver: board("nanokvm-pcie").unwrap(),
        fps: 30,
        kbps: 3000,
        group: 60,
    };
    (
        Video::new(
            Box::new(Logged::new(fake.clone())),
            settings,
            Usable {
                list: sizes::COMMON.into(),
                step: 8,
            },
            counters.copy(),
        ),
        counters,
    )
}

fn is_clean(fake: &Fake) -> bool {
    let s = fake.0.borrow();
    s.extra_stops == 0 && s.pools == 0 && !s.scaler && !s.encoder && !s.capturing
}

#[test]
fn pictures_come_and_everything_is_taken_down() {
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    fake.0.borrow_mut().confined = true;
    assert_eq!(v.signal(), Signal::Unknown);
    counters.set(0);
    assert_eq!(v.signal(), Signal::None);
    counters.set(60);
    assert_eq!(
        v.signal(),
        Signal::Active {
            width: 1920,
            height: 1080,
            fps: 30
        }
    );

    fake.0.borrow_mut().pictures = vec![(1, 50), (5, 1000), (1, 60)];
    // The one that depends on an earlier picture is left out.
    let p = v.next_picture(true, WAIT).unwrap().unwrap();
    assert_eq!((p.complete, p.data.len()), (true, 1010));
    let p = v.next_picture(false, WAIT).unwrap().unwrap();
    assert_eq!((p.complete, p.data.len()), (false, 70));
    assert!(v.next_picture(false, WAIT).unwrap().is_none());

    v.pause();
    assert!(!fake.0.borrow().encoder);
    fake.0.borrow_mut().pictures = vec![(5, 5)];
    assert!(v.next_picture(false, WAIT).unwrap().unwrap().complete);
    drop(v);
    assert!(is_clean(&fake));
}

/// How often the encoder was open, over a start, a stop and another start.
#[test]
fn the_encoder_is_open_as_long_as_the_trial_says() {
    for node in [
        EncoderNode::Reopen,
        EncoderNode::Keep,
        EncoderNode::KeepToExit,
    ] {
        let fake = Fake::default();
        let trial = Trial {
            node,
            ..Trial::NONE
        };
        let mut v = start_with(&fake, trial).0.unwrap();
        let reopen = node == EncoderNode::Reopen;
        assert_eq!(fake.0.borrow().node, !reopen);
        for _ in 0..2 {
            fake.0.borrow_mut().pictures = vec![(5, 5)];
            assert!(v.next_picture(true, WAIT).unwrap().is_some());
            v.pause();
            assert_eq!(fake.0.borrow().node, !reopen);
        }
        drop(v);
        assert!(is_clean(&fake));
        assert_eq!(fake.0.borrow().node, node == EncoderNode::KeepToExit);
    }
}

#[test]
fn a_complete_picture_is_waited_for() {
    let fake = Fake::default();
    let mut v = start(&fake).0.unwrap();
    fake.0.borrow_mut().pictures = vec![(5, 5), (1, 5), (1, 5)];
    assert!(v.next_picture(true, WAIT).unwrap().is_some());
    assert!(v.next_picture(true, WAIT).unwrap().is_none());
    // Still wanted, also without asking again.
    fake.0.borrow_mut().pictures = vec![(1, 5), (5, 5)];
    assert!(v.next_picture(false, WAIT).unwrap().unwrap().complete);
}

#[test]
fn a_new_picture_rate_sets_up_the_encoder_again() {
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    fake.0.borrow_mut().pictures = vec![(5, 5), (5, 5), (1, 5)];
    v.next_picture(true, WAIT).unwrap().unwrap();
    counters.set(30);
    v.next_picture(false, WAIT).unwrap().unwrap();
    v.next_picture(false, WAIT).unwrap().unwrap();
    let created = fake
        .0
        .borrow()
        .calls
        .iter()
        .filter(|c| *c == ENC_CREATE.name)
        .count();
    assert_eq!(created, 2);
}

#[test]
fn a_choice_starts_a_new_encoder_and_capture_goes_on() {
    use gluur_core::video::Quality;
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    counters.set(60);
    fake.0.borrow_mut().confined = true;
    let mut fps = Vec::new();
    // The same choice again changes nothing. The last one is for a computer that sends fewer pictures.
    for (q, sent) in [
        (Quality::Sharp, 60),
        (Quality::Smooth, 60),
        (Quality::Smooth, 60),
        (Quality::Slow, 60),
        (Quality::Smooth, 30),
    ] {
        counters.set(sent);
        v.set_rate(q.rate());
        assert!(fake.0.borrow().capturing);
        fake.0.borrow_mut().pictures = vec![(1, 5), (5, 5)];
        let p = v.next_picture(false, WAIT).unwrap().unwrap();
        fps.push(match v.signal() {
            Signal::Active { fps, .. } => (fps, p.complete),
            s => panic!("{s:?}"),
        });
    }
    assert_eq!(
        fps,
        [(30, true), (60, true), (60, false), (10, true), (30, true)]
    );
    assert_eq!(
        fake.0.borrow().rates,
        [
            [60, 30, 60, 30, 30, 3000],
            [60, 60, 120, 60, 60, 6000],
            [60, 10, 120, 10, 10, 500],
            [30, 30, 120, 30, 30, 6000],
        ]
    );
    // Also while nobody watches, and right after the start.
    v.pause();
    v.set_rate(Quality::Slow.rate());
    assert_eq!(fake.0.borrow().rates.len(), 4);
    drop(v);
    assert!(is_clean(&fake));
}

#[test]
fn leftovers_of_a_killed_process_are_removed() {
    let fake = Fake::default();
    let mut v = start(&fake).0.unwrap();
    let _ = v.next_picture(true, WAIT);
    std::mem::forget(v);
    let mut v = start(&fake).0.unwrap();
    assert_eq!(fake.0.borrow().pools, 1);
    fake.0.borrow_mut().pictures = vec![(5, 5)];
    assert!(v.next_picture(true, WAIT).unwrap().is_some());
    drop(v);
    assert!(is_clean(&fake));
}

#[test]
fn a_failure_at_any_step_leaves_nothing_behind() {
    let fake = Fake::default();
    let mut v = start(&fake).0.unwrap();
    let _ = v.next_picture(true, WAIT);
    let mut steps = fake.0.borrow().calls.clone();
    drop(v);
    steps.sort();
    steps.dedup();
    // Requests that taking down needs too, and those whose failure is no error.
    steps.retain(|s| {
        ![POOLS.name, SYS_BIND.name, VI_SET.name, ENC_GET_PICTURE.name].contains(&s.as_str())
    });
    assert!(steps.len() > 15);
    for step in steps {
        let fake = Fake::default();
        fake.0.borrow_mut().broken = Some(step.clone().leak());
        let failed = match start(&fake).0 {
            Ok(mut v) => v.next_picture(true, WAIT).is_err(),
            Err(_) => true,
        };
        assert!(failed, "{step} was ignored");
        assert!(is_clean(&fake), "{step} left something behind");
    }
}

#[test]
fn an_empty_picture_and_a_lost_encoder_are_recovered() {
    let fake = Fake::default();
    let mut v = start(&fake).0.unwrap();
    fake.0.borrow_mut().pictures = vec![(5, 5), (1, 0), (1, 5), (5, 6)];
    v.next_picture(true, WAIT).unwrap().unwrap();
    // The picture after the empty one depends on it.
    let p = v.next_picture(false, WAIT).unwrap().unwrap();
    assert_eq!((p.complete, p.data.len()), (true, 12));
    {
        let mut s = fake.0.borrow_mut();
        (s.encoder, s.running) = (false, false);
    }
    assert!(v.next_picture(false, WAIT).unwrap().is_none());
    fake.0.borrow_mut().pictures = vec![(1, 5), (5, 5)];
    assert!(v.next_picture(false, WAIT).unwrap().unwrap().complete);
}

#[test]
fn an_encoder_of_a_killed_process_is_replaced_while_capture_goes_on() {
    let fake = Fake::default();
    let capture = start(&fake).0.unwrap();
    let settings = capture.settings;
    let encoder = || Video::only_encoder(Box::new(fake.clone()), settings, 3).unwrap();
    for _ in 0..2 {
        fake.0.borrow_mut().pictures = vec![(5, 5), (5, 5)];
        let mut killed = encoder();
        assert!(killed.next_picture(true, WAIT).unwrap().is_some());
        std::mem::forget(killed);
        assert!(fake.0.borrow().encoder);
        let mut v = encoder();
        assert!(!fake.0.borrow().encoder);
        assert!(v.next_picture(true, WAIT).unwrap().is_some());
        fake.0.borrow_mut().capturing = false; // That the capture device closes is only this process's own view.
        fake.0.borrow_mut().open.clear();
        drop(v);
        fake.0.borrow_mut().capturing = true;
    }
    assert_eq!(fake.0.borrow().pools, 1);
    drop(capture);
    assert!(is_clean(&fake));
}

/// Only one test can do this, because the record belongs to the process. It is started again for each trial.
#[test]
fn each_step_is_on_the_disk_before_it_is_done() {
    const NODE: &str = "GLUUR_TEST_NODE";
    let nodes = [
        EncoderNode::Reopen,
        EncoderNode::Keep,
        EncoderNode::KeepToExit,
    ];
    let Ok(n) = std::env::var(NODE) else {
        for (n, node) in nodes.iter().enumerate() {
            let name = "video::tests::each_step_is_on_the_disk_before_it_is_done";
            let ok = std::process::Command::new(std::env::current_exe().unwrap())
                .args([name, "--exact", "--test-threads=1"])
                .env(NODE, n.to_string())
                .status()
                .unwrap()
                .success();
            assert!(ok, "{node:?}");
        }
        return;
    };
    let node = nodes[n.parse::<usize>().unwrap()];
    let folder = std::env::var("GLUUR_STEPS").map_or(std::env::temp_dir(), Into::into);
    let path = folder.join(format!("gluur-steps-{node:?}-{}", std::process::id()));
    gluur_core::steps::open(&path, "video").unwrap();
    let fake = Fake::default();
    let trial = Trial {
        node,
        ..Trial::NONE
    };
    let mut v = start_with(&fake, trial).0.unwrap();
    for _ in 0..2 {
        fake.0.borrow_mut().pictures = vec![(5, 5)];
        v.next_picture(true, Duration::from_secs(10))
            .unwrap()
            .unwrap();
        v.pause();
    }
    drop(v);
    let text = std::fs::read_to_string(&path).unwrap();
    if std::env::var_os("GLUUR_STEPS").is_none() {
        std::fs::remove_file(&path).unwrap();
    }
    let lines: Vec<&str> = text
        .lines()
        .filter_map(|l| l.split_once(": "))
        .map(|l| l.1)
        .collect();
    let done = lines.iter().filter(|l| l.starts_with("done: ")).count();
    let calls = fake.0.borrow().calls.len();
    assert!(done > calls, "{done} of {calls}");
    for (i, l) in lines.iter().enumerate() {
        if let Some(what) = l.strip_prefix("done: ") {
            assert_eq!(lines[i - 1], what);
        }
    }
}

#[test]
fn capture_does_not_stop_before_the_first_picture() {
    let time = |trial, picture| {
        let fake = Fake::default();
        let (v, counters) = start_with(&fake, trial);
        if picture {
            counters.set_captured();
        }
        let began = Instant::now();
        drop(v.unwrap());
        assert!(is_clean(&fake));
        began.elapsed()
    };
    let early = Trial {
        early: true,
        ..Trial::NONE
    };
    assert!(time(Trial::NONE, false) >= FIRST);
    assert!(time(Trial::NONE, true) < FIRST);
    assert!(time(early, false) < FIRST);
    // It ran for long without a picture, as with a wrong size. Then there is nothing to wait for.
    let fake = Fake::default();
    let mut v = start(&fake).0.unwrap();
    v.since = v.since.map(|b| b - 2 * FIRST);
    let end = Instant::now();
    drop(v);
    assert!(end.elapsed() < FIRST && is_clean(&fake));
}

#[test]
fn it_also_waits_when_the_start_fails_after_capture_began() {
    // The counters of a new start know nothing yet, so without a picture it takes the whole time.
    let fake = Fake::default();
    fake.0.borrow_mut().no_fill = true;
    let began = Instant::now();
    assert!(start(&fake).0.is_err());
    assert!(began.elapsed() >= FIRST);
    assert!(is_clean(&fake));

    // Before capture began there is nothing to wait for, and nothing to stop.
    let fake = Fake::default();
    fake.0.borrow_mut().broken = Some(GROUP_CREATE.name);
    let began = Instant::now();
    assert!(start(&fake).0.is_err());
    assert!(began.elapsed() < FIRST);
    assert!(is_clean(&fake));
}

/// Every request has the size of the computer, and the memory fits. video-interface.md, 3.2, 5.4 and 5.5.
#[test]
fn every_size_is_set_everywhere() {
    for size in sizes::COMMON {
        let fake = Fake::default();
        let (v, counters) = start_for(&fake, Trial::NONE, Some(size.into()));
        let mut v = v.unwrap();
        counters.set(60);
        fake.0.borrow_mut().pictures = vec![(5, 5)];
        assert!(v.next_picture(true, WAIT).unwrap().is_some());
        let (width, height) = (size.width, size.height);
        assert!(
            matches!(v.signal(), Signal::Active { width: w, height: h, .. } if (w, h) == (width, height))
        );
        {
            let s = fake.0.borrow();
            let (w, h) = (u32::from(width), u32::from(height));
            assert_eq!(s.sizes.len(), 11, "{:?}", s.sizes);
            assert!(
                s.sizes.iter().all(|t| (t.1, t.2) == (w, h)),
                "{size}: {:?}",
                s.sizes
            );
            let row = w.div_ceil(64) * 64;
            assert_eq!(s.block, row * (h.div_ceil(16) * 16) * 3 / 2);
            // Only what the encoder reads after the last line, and that is nothing with these heights.
            let wanted = if h % 16 == 0 {
                vec![]
            } else {
                vec![row * h * 3 / 2; 2]
            };
            assert_eq!(s.filled, wanted);
            assert_eq!(get32(&s.config, 8), row * (h.div_ceil(32) * 32) * 2);
        }
        drop(v);
        assert!(is_clean(&fake));
    }
}

#[test]
fn another_size_of_the_computer_asks_for_a_new_start() {
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    v.search = Search::new(
        sizes::COMMON.into(),
        sizes::COMMON[0].into(),
        Pace {
            patience: Duration::ZERO,
            ..Pace::BOARD
        },
    );
    // Not before it was measured, not without a signal, and not while pictures come.
    counters.set_starts(true);
    assert_eq!(v.start_again(), None);
    counters.set_starts(false);
    counters.set(0);
    assert_eq!((v.start_again(), v.signal()), (None, Signal::None));
    counters.set_starts(true);
    counters.set(60);
    assert_eq!(v.start_again(), None);
    counters.set(0);
    assert_eq!(v.signal(), Signal::Unknown);
    let next = v.start_again().unwrap();
    assert_eq!(next.size, sizes::COMMON[1]);
    drop(v);
    let mut v = start_for(&fake, Trial::NONE, Some(next)).0.unwrap();
    assert_eq!(v.size, next.size.into());
    fake.0.borrow_mut().pictures = vec![(5, 5)];
    assert!(v.next_picture(true, WAIT).unwrap().is_some());
}

/// The driver says this about the size while the set one gives no pictures.
fn measured(
    v: &mut Video,
    counters: &Counters,
    from: Next,
    size: (u16, u16),
    twice: bool,
) -> Option<Next> {
    v.search = Search::new(
        sizes::COMMON.into(),
        from,
        Pace {
            patience: Duration::ZERO,
            ..PACE
        },
    )
    .with_others(8);
    counters.set(0);
    counters.set_starts(true);
    let size = sizes::Size::new(size.0, size.1);
    counters.set_source(Some(Source { size, twice }));
    v.start_again()
}

#[test]
fn the_size_that_the_driver_measured_comes_next() {
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    let next = measured(
        &mut v,
        &counters,
        sizes::COMMON[0].into(),
        (720, 576),
        false,
    )
    .unwrap();
    assert_eq!(next.size, sizes::COMMON[17]);
    drop(v);
    // It gives no picture either, and the driver has nothing better: the list, without this one.
    let (v, counters) = start_for(&fake, Trial::NONE, Some(next));
    let next = measured(&mut v.unwrap(), &counters, next, (720, 576), true).unwrap();
    assert_eq!(next.size, sizes::COMMON[1]);
    let (v, counters) = start_for(&fake, Trial::NONE, Some(next));
    let next = measured(&mut v.unwrap(), &counters, next, (720, 576), true).unwrap();
    assert_eq!(next.size, sizes::COMMON[2]);
}

#[test]
fn a_measured_size_outside_the_list_is_seen_twice_first() {
    let fake = Fake::default();
    let (v, counters) = start(&fake);
    let mut v = v.unwrap();
    let hd = sizes::COMMON[0].into();
    // Nobody can show this one, so nothing starts again and the page says its size.
    let odd = (1366, 768);
    assert_eq!(measured(&mut v, &counters, hd, odd, true), None);
    let wrong = Some(sizes::Size::new(1366, 768));
    assert_eq!(v.signal(), Signal::Unusable(wrong.into()));
    // Once is not enough to believe it: the list goes on.
    let next = measured(&mut v, &counters, hd, odd, false).unwrap();
    assert_eq!(next.size, sizes::COMMON[1]);
    assert_eq!(v.signal(), Signal::Unknown);

    let next = measured(&mut v, &counters, hd, (1280, 768), false).unwrap();
    assert_eq!(next.size, sizes::COMMON[1]);
    let next = measured(&mut v, &counters, hd, (1280, 768), true).unwrap();
    assert_eq!(next.size, sizes::Size::new(1280, 768));
    drop(v);
    let (v, counters) = start_for(&fake, Trial::NONE, Some(next));
    let mut v = v.unwrap();
    counters.set(60);
    fake.0.borrow_mut().pictures = vec![(5, 5)];
    assert!(v.next_picture(true, WAIT).unwrap().is_some());
    assert!(matches!(
        v.signal(),
        Signal::Active {
            width: 1280,
            height: 768,
            ..
        }
    ));
}

#[test]
fn a_size_that_would_be_slanted_is_refused_before_anything_starts() {
    let fake = Fake::default();
    let odd = sizes::Size::new(1366, 768);
    assert!(start_for(&fake, Trial::NONE, Some(odd.into())).0.is_err());
    assert!(fake.0.borrow().calls.is_empty());
}
