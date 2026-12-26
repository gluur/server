# Milestone 2: live video on the PCIe card

## First card test

`gluur test-video` starts the video role as the server does, takes the place of the web role, and checks: a complete first picture,
the picture rate, a complete picture on request, a stop and a new start, and that all video memory is free at the end.

On the card, in one folder with `gluur` (riscv64) and `card-test.sh`, as root, with the other server stopped:

    sh card-test.sh 10 nanokvm-pcie

It writes `result.txt` and `out/sample.h264` there. It takes about 25 s, and it stops by itself after 80 s at the latest unless a driver
hangs in the kernel. It refuses to start while another process has a video device open.

What it changes outside the folder: the state of the video drivers, which it takes down again, and the ten pin registers of the video
receiver (value 3). It removes an encoder and memory pools that a killed process left behind. It does not touch GPIO, I2C, the
watchdog, USB or flash. The HDMI bridge must already be running, and the source must send 1920x1080: the size is assumed, not read.

Tested without hardware: every argument is compared with the bytes that nanokvm-go makes; a simulated kernel checks the order of the
calls, leftovers of a killed process, and that a failure at any step leaves nothing behind.

Result on the PCIe card (2026-12-25, fresh boot): passed. First picture after 78 ms, 29.9 pictures/s, longest gap 38 ms, a complete
picture 69 ms after asking, 3.9% of the processor and 116 kB of its own memory for the video role. Two of the ten pin registers had
other values before (0x03001170 = 0, 0x0300118c = 5).

## Second card test: live video

`tools/card-live.sh` runs the whole server on the card, on port 8443, and writes what each role uses. `gluur-peep` (tools/client) runs on
a PC and watches: one viewer over WebRTC, one without WebRTC, and three at once. It writes pictures per second, gaps between pictures,
packets that were lost when they were first sent, and breaks in the video. Losses that were repaired are not errors.

    card:  sh card-live.sh 90 30
    PC:    ./gluur-peep <address>:8443 <setup code> 30 10

Result on the PCIe card (2026-12-25), one network hop away, still text screen at about 500 kbit/s: passed.

| | 30/s wanted | 60/s wanted |
|---|---|---|
| One viewer | 30.1/s, longest gap 110 ms | 60.2/s, longest gap 111 ms |
| Without WebRTC | 30.0/s, longest 71 ms | 60.1/s, longest 76 ms |
| Three viewers, each | 30.3/s, longest 198 to 222 ms | 60.6/s, longest 177 to 201 ms |
| Lost packets | 0 | 0 |
| Web role | 1 to 4%, three viewers up to 14% | 3 to 8%, three viewers up to 18% |
| Video role | 3% | 3 to 4% |

The card uses about 13% without viewers.

The long gaps fit complete pictures, which come every two seconds: about 114 kB, so 100 packets, which take about 0.3 ms each (see
below). Three viewers are served one after the other, so the last one waits three times as long. `gluur-peep` now writes which picture
came after the longest gap, to check this.

## Third card test: load, crypto engine, grouped sending

Video packets now stay as they are until just before they are sent. Then up to 16 are protected at once, by the crypto engine
(`/dev/nk-srtp`) or in software, and packets of the same size go to the kernel with one call (UDP GSO). If the engine is missing or
fails, software takes over for that viewer. If the kernel cannot group, packets go one by one.

A packet can never leave unprotected: every packet that comes out of the WebRTC library brings either proof of protection or a note
with what is missing, and a viewer where these do not match is closed. When the engine reports that it did only some packets, the
others are thrown away and not repaired, because encrypting twice with the same counter gives the plain text back.

`card-live.sh load` starts the server nine times: 5, 10 and 20 Mbit/s, each without both, with the engine, and with the engine and
groups. Each picture is a complete one, so a still screen needs the whole bit rate. `gluur-peep ... load 9` watches with one viewer and
then with three.

    card:  sh card-live.sh load
    PC:    ./gluur-peep <address>:8443 <setup code> 30 8 load 9

Result on the PCIe card (2026-12-25): passed, all nine runs. Pictures per second, kbit/s; the part of the processor for the web role and
for everything; with three viewers the longest gap. No packet was lost or thrown away, and the engine did every packet when it was on.

| Asked | How | One viewer | Web / all | Three viewers, each | Longest gap |
|---|---|---|---|---|---|
| 5 Mbit/s | software | 30.1, 8323 | 29.8% / 53.1% | 22.8, 6151 | 233 ms |
| | engine | 30.0, 8323 | 22.0% / 43.0% | 29.1, 7867 | 153 ms |
| | engine and groups | 30.0, 8323 | 19.5% / 40.8% | 29.7, 8042 | 139 ms |
| 10 Mbit/s | software | 30.0, 9983 | 37.2% / 65.1% | 19.4, 6298 | 210 ms |
| | engine | 30.1, 9983 | 24.5% / 47.2% | 27.9, 9018 | 190 ms |
| | engine and groups | 30.0, 9983 | 20.8% / 46.9% | 29.1, 9434 | 176 ms |
| 20 Mbit/s | software | 27.3, 17668 | 65.8% / 93.7% | 10.5, 6493 | 436 ms |
| | engine | 29.4, 19086 | 49.4% / 79.4% | 15.5, 9700 | 291 ms |
| | engine and groups | 30.2, 19503 | 38.2% / 69.7% | 18.7, 11746 | 258 ms |

At 5 Mbit/s the encoder made 8.3: with only complete pictures and its lowest quality limit it cannot go lower.

The engine and groups are on by default; `--engine off` and `--groups off` switch them off.

### When the web role cannot keep up

Today the web role then reads slower from the video role, whose write waits, so the encoder makes fewer pictures for everybody. The
delay is limited by what fits in the socket between them. A viewer whose packets wait for more than 500 ms loses them and gets a new
complete picture. This is about the processor; for one slow network see "A viewer with a slow network". Planned: lower the bit rate of
the encoder, for all viewers.

`gluur-peep` writes the "extra delay": how much longer a picture was on its way than the fastest picture of the same test. The real
delay cannot be measured that way, because the clocks of the card and the PC have nothing in common.

## Fourth card test: users and filters

Each role opens what it needs as root and then gives up its rights, before it listens to anybody (`crates/gluur/src/sandbox.rs`):

1. An own user and group, no other groups, no capabilities, and no way to get them back.
2. An own folder as the whole file system: `web` for the web role, `video` with only the encoder's firmware for the video role, and the
   empty folder `nothing` for the input role.
3. A filter for system calls. A call that is not on the list ends the role, and it writes `refused system call <number>`. In the video
   role it fails with "not supported" instead.

After that no role can open a socket, start a program, make a process, send signals to others or make memory that can run. Only the web
role can open files, and it sees only its own folder. The video role may send only the 34 requests to the drivers that we use, the web
role the two of the crypto engine.

    card:  sh card-live.sh roles

This runs `gluur test-roles`, where a process for each role and each forbidden thing gives up its rights in the same way and then tries
it, and then `test-video`. `card-live.sh` also checks the running roles from the outside, in every mode. `tools/test-root.sh` runs all
this in a virtual machine with root rights, also with the riscv64 program on an emulated riscv64 machine.

Consequences:

- The video role keeps the encoder device open from the start until its last encoder is gone. Before, it closed it with each encoder. The
  spec describes only that.
- The web role opens the crypto engine for ten viewers before it gives up its rights, and gives a used one new keys for the next viewer.
- Without a filter in the kernel the server does not start, unless `--filter off` says so.

What is left: the video role keeps `/dev/mem` open for reading, because the encoder's pictures are at physical addresses. Somebody who
takes over that role can read all memory, also that of the web role, but cannot write it and has no network. The filter could limit this to
the memory of the video drivers.

Result on the PCIe card (2026-12-25, commit 5e71264): the whole card hung in `card-live.sh roles` and did not answer again. The cause is
not known. The requests to the drivers and their order were the same as in the third test. What differed for the drivers: the device of
the encoder stayed open from the start until the process ended, and the counters in `/proc/cvitek/vi_dbg` were opened once and read only
after the start. The own user, folder and filter were new too.

A likely explanation, not proven (`nanokvm-go/specs/s6-capture-stop.md`, 3, and `s7-encoder-node.md`, 2 and 3): the encoder's driver
reads its firmware for each new encoder, in the root folder of the calling process. The video role was already in its empty folder, so its
first encoder must have failed. The role then ended, and capture stopped moments after its start, perhaps during the first picture. A stop
at that moment does not wait for the picture, and that may be able to stall the chip.

These two specs replace what the kernel side told us before. Most of what they say was read in the driver's source and not tested. What we
do now:

- The video role's folder has a copy of the firmware, which only root can change. Without a readable firmware capture does not start.
- Before capture stops, the role waits for the first complete picture, 2 s at most, also when something else failed (s6, 5.1). A picture
  from the encoder shows it, or the counter `VIPreFECh0Cnt`. That counter is read once before the start, so the role starts 1 s later.
- Capture is stopped once for each start. Only the clean-up after a killed process may do it a second time (s6, 5.5).
- The capture device closes last, 200 ms after the others, and after the last read of the counters. It is opened anew for each start.
- After an error of the encoder capture goes on, and the next try comes after 2 s, then later each time.
- The video role ignores the usual signals, and waits for a picture at most 1 s at a time. A system call that the filter refuses fails
  there and does not end the role. Only the tests that are about it kill a process while it captures.
- The encoder's device stays open, and a second encoder is created on it. That this works was only read. Step 2 tests it; if it fails, the
  device has to be opened for each encoder, and the role needs a way to do that without its rights.

Not done: creating the encoder before capture starts (s6, 5.2, allowed but untested). A crash of the video role still closes the capture
device without the wait.

`tools/card-steps.sh` now does one new thing at a time, and each step is on the disk before it is done. Since then the video role closes
the encoder's device before the memory pools go away, as the spec says (6.2). Whether that matters is not known.

## Picture size from the HDMI bridge

`crates/board-sg2002/src/bridge.rs` asks the bridge whether there is a signal and how large the picture is, following
`nanokvm-go/specs/s3-bridge.md`. Tested against a simulated bridge that accepts only what the spec lists; never tried on hardware.
`gluur test-bridge` does it once. The server does not use it yet, for three reasons:

- The spec allows access only to the variant `ux`, and no register of that variant has been observed yet. On `c`, `d` and `ue` even
  reading is forbidden, so there the size stays unknown until the spec allows more.
- Capture of another size than 1920x1080 has never worked in our tests (video-interface.md, 5.8).
- A new size means to stop and start capture, and that waits for the result of the split test.

We leave out one optional write that the stock software does (register 0x10, "watchdog" of the bridge). Whether that matters is open.

## A viewer with a slow network

All viewers share one encoder, and each picture builds on the one before. So a slow viewer gets fewer pictures: once one is skipped,
nothing helps until the next complete one. The encoder's settings do not change; a lower bit rate for all is a later step.

- Over WebRTC (`crates/gluur-rtc/src/flow.rs`): the browser reports about once a second which packet arrived last. From when that
  packet was sent follow the delay and the speed of the network. Only when packets wait longer than 0.3 s, or more than 10% get lost,
  is there a limit: 0.4 s of data may wait, and a complete picture on top. With good reports the limit rises and then goes away. When
  no report comes for 3 s, one complete picture every 3 s tries whether the network is back.
- Without WebRTC (`crates/gluur-web/src/live.rs`): pictures older than 0.5 s are skipped, plus the time that the last complete picture
  took. The kernel keeps at most 32 kB for the page beyond what the network takes, so the rest waits where we can still drop it.
- Complete pictures are large and go to everybody. A viewer that asks again within 10 s waits until the last one is 2 s old, so a slow
  viewer causes at most one every 2 s, for all slow viewers together.

We do not use the estimator of `str0m`: it always comes with a pacer and extra packets to try the network, which cost time on the chip.

Simulated, 20 s, a busy screen with 2.6 Mbit/s, one viewer with 0.8 Mbit/s and two fast ones (`tests/live.rs`):

| | slow viewer | fast viewers |
|---|---|---|
| WebRTC | 84 pictures, at most 2.2 s late | all pictures, at most 32 ms late, 12 complete ones |
| without WebRTC | 76 pictures, at most 1.2 s late | all pictures, at most 21 ms late, 12 complete ones |
| WebRTC, limit switched off | 13.5 s late after 20 s | not measured |

Late means later than the fastest picture. Nothing of this was tried on the card or on a real slow network.

### Networks without room for a large picture

A complete picture is about 50 packets at once. Some networks have no room for that and throw the rest away, although they are fast enough
on average. So once at least 5 packets and more than 1% got lost, the packets for that viewer are spread over time, in groups of 5 ms:

- At first at 4 times the bytes that all pictures need, and closer to 1.5 times with each further loss. Without loss it goes back up by 1%
  a second, and at 20 times the spreading ends.
- When the viewer has a limit (above), its packets go out at that speed. The speed at which many packets got lost is remembered, and
  approached only slowly.
- Messages about the connection do not wait for video. Viewers that never lost packets are not touched, so nothing changes for them.

The price is delay: a complete picture of 60 kB takes up to about 0.15 s longer without a limit, and as long as the network needs with one.

Simulated, pictures of 10 kB at 30 per second and complete ones of 60 kB, 120 s, room for 15 kB. Here lost packets are not sent again, so
one lost packet spoils a picture:

| The network takes | Pictures that arrived whole |
|---|---|
| 60 kB/s | 288 of 321 (without spreading 0 of 374) |
| 120 kB/s | 828 of 903 |
| 400 kB/s | all 3600 |
| 3 MB/s | all 3600 |

Through the whole server with 600 kB/s and room for 20 kB, 20 s: 1 gap in the video and 41 packets lost, against 4 gaps and 413 packets
without spreading (one run each). The fast viewer next to it lost nothing.

When there is a signal but no picture for 3 s while somebody watches, the page says so, and names the only size that the board can show
(1920x1080 for now, a constant in `board-sg2002/src/video.rs`). The same hint is in the message for a missing signal, because the
picture rate that we read from the video input is 0 in both cases (seen with 1280x960 on the Cube, video-interface.md, 5.8).

## What each role needs

| Role | User and group | Needs |
|---|---|---|
| start | root | starts the others; later the small screen |
| web | `gluur-web`, 8101 | its state folder; opened as root: port 443 (TCP and UDP), `/dev/nk-srtp` |
| video | `gluur-video`, 8102 | opened as root: `/dev/cvi-base`, `cvi-sys`, `cvi-vi`, `cvi-vpss`, `cvi-mipi-rx`, `cvi_vc_enc0`, `/proc/cvitek/vi_dbg`, `/dev/mem` (for writing only while it starts); `/proc/cvitek/vb` |
| input | `gluur-input`, 8103 | the USB keyboard and mouse devices, in a later milestone |

For the image: the three users and groups with these numbers, without a shell, a password or other members. The numbers are in the
program, so the names are only for people. Because the devices are opened as root, all of them can stay `root:root` with mode 0600. The kernel needs
`CONFIG_SECCOMP_FILTER`. The state folder belongs to root; the server makes the folders in it. The encoder driver reads
`/usr/share/fw_vcodec/coda980.bin` itself.

## Measured on the card with `gluur-bench`

- TLS with `ring`: ChaCha20 14.9 MB/s sending, AES-128-GCM 5.4 MB/s. So the server must prefer ChaCha20.
- Sockets between roles: 40 kB in 0.30 ms, shared memory 0.23 ms. Not worth shared memory.
- Argon2id with 19 MB and 2 passes: 0.72 s.
- WebRTC, 40 kB pictures: 0.30 ms per packet, 0.17 ms of that for packet encryption. Sending by the kernel is not included.

## Many new connections, and gaps in the video (2026-12-25)

Card test 8 had one gap of 1762 ms while new connections kept the web role busy, and 19 pictures were skipped "for a slow network". Other runs had 286 to 377 ms.
The web role is one thread. What was found, each measured alone:

| Cause | Before | After |
|---|---|---|
| All waiting handshakes ran one after another before the video got its turn. Now one step of one handshake runs at a time, and everything else goes first. | 4 at once: longest gap 77 to 85 ms; 30 at once: 2450 to 2670 ms and 17 to 21 pictures/s | 65 to 68 ms; 59 to 70 ms and 30 pictures/s |
| While the thread was busy, a report of the browser waited in our own socket, and that counted as a slow network. Now the time in which nothing was read is taken off. | web role stopped for 450 ms, 8 times: in one of 3 runs 56 pictures skipped | none in 14 runs |
| After skipped pictures a viewer that asked less than 10 s ago waited until the last complete picture was 2 s old. That protects the others, so who watches alone does not wait any more. | network of 200 kB/s: longest gap 2.3 to 2.4 s; 100 kB/s: 1.5 to 2.0 s | 0.5 to 0.6 s; 0.8 to 0.9 s, and 20 to 40% more pictures |

The first row is from an emulated riscv64 machine with one processor for the server (`gluur-peep ... viewers 2 busy 30`), the others from the simulated board on a PC. Fewer
new connections per second are made with 30 at once: about 1400 instead of 1700 in the same time. Asking the runtime to look for packets after every task did not help.

Together the second and third row explain the gap of 1762 ms well, but it was not seen again on a card, so this is not proven.

Card test 9 on the PCIe card (2026-12-25, commit 52f1845) passed, all 12 runs:

| Run | Pictures/s | Longest gap |
|---|---|---|
| `viewers 10 busy` (4 at once), 8 runs | 30.1 | 105 to 165 ms |
| `viewers 10 busy 30`, 3 runs | 30.1 to 30.2 | 111 to 128 ms, with about 1250 new connections per run |
| `card-live.sh 90` with `30 10` | passed | 104 ms over WebRTC, 58 ms direct, up to 157 ms with three viewers |

No picture was skipped for a slow network. The server of card test 8 failed `busy 30` in 3 of 3 runs: the first viewer got no picture within 10 s. The gap of 1762 ms came
in one of 8 runs before, so this fits the explanation but does not strictly prove it. Not covered: moving content and a real browser.

## The choice of the quality

| Choice | Pictures/s, at most | kbit/s | Complete picture every |
|---|---|---|---|
| Sharp (normal) | 30 | 3000 | 30 x 2 pictures |
| Smooth | 60 | 6000 | 60 x 2 |
| Slow network | 10 | 500 (800 and 10 x 2 until 2026-12-26, see `slow-networks.md`) | 10 x 12 |

- It is the same for all viewers, because each picture is encoded once. Only the page with control can change it. The web role stores it in `web/quality`.
- The web role sends the name of the choice, not numbers, so it cannot ask the hardware for anything else. The video role takes down the encoder and the next picture starts a
  new one; capture goes on. The steps are the same as when the last viewer leaves and a new one comes. At most one change per second reaches the video role.
- `--fps`, `--kbps` and `--complete-every` fix the rate, and then the page shows no choice. So the tests of `card-live.sh` with these options measure the same as before.
- The hub now wakes up at least every 40 ms while somebody watches. With 10 pictures/s it would otherwise take each quiet moment for a pause of the server, and then not see a
  slow network.
- Simulated, a network of 150 kB/s and a busy screen, 12 s: "sharp" skipped 231 pictures, "slow" none.

Not tried on a card yet: `sh card-test.sh 10 nanokvm-pcie` now ends with the three choices and says how long each change takes. Open until then: that time, the look of moving
content, and whether the encoder reaches 800 kbit/s with a busy 1920x1080 screen.

**Seen once and not explained:** `large_pictures_get_through_a_network_without_room` failed in one complete run, with 487 of 1257 packets lost and a delay of 4 s. It passed in
more than 30 runs after that, with and without load, before and after these changes.

**A test that needs quiet:** `the_video_test_passes_and_stores_a_sample` sometimes measured 15 to 25 instead of 30 pictures/s in `tools/check.sh`. Next to the other test
programs, which are slow builds and all run at once, it failed 8 of 8 times, and alone it passed 34 of 34. So the script now runs it after the others. The limit is the same.
