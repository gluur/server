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

`tools/card-live.sh` runs the whole server on the card, on port 8443, and writes what each role uses. `gluur-watch` (tools/client) runs on
a PC and watches: one viewer over WebRTC, one without WebRTC, and three at once. It writes pictures per second, gaps between pictures,
packets that were lost when they were first sent, and breaks in the video. Losses that were repaired are not errors.

    card:  sh card-live.sh 90 30
    PC:    ./gluur-watch <address>:8443 <setup code> 30 10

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
below). Three viewers are served one after the other, so the last one waits three times as long. `gluur-watch` now writes which picture
came after the longest gap, to check this.

## Third card test: load, crypto engine, grouped sending

Video packets now stay as they are until just before they are sent. Then up to 16 are protected at once, by the crypto engine
(`/dev/nk-srtp`) or in software, and packets of the same size go to the kernel with one call (UDP GSO). If the engine is missing or
fails, software takes over for that viewer. If the kernel cannot group, packets go one by one.

A packet can never leave unprotected: every packet that comes out of the WebRTC library brings either proof of protection or a note
with what is missing, and a viewer where these do not match is closed. When the engine reports that it did only some packets, the
others are thrown away and not repaired, because encrypting twice with the same counter gives the plain text back.

`card-live.sh load` starts the server nine times: 5, 10 and 20 Mbit/s, each without both, with the engine, and with the engine and
groups. Each picture is a complete one, so a still screen needs the whole bit rate. `gluur-watch ... load 9` watches with one viewer and
then with three.

    card:  sh card-live.sh load
    PC:    ./gluur-watch <address>:8443 <setup code> 30 8 load 9

## What each role needs

| Role | User now | User planned | Needs |
|---|---|---|---|
| start | root | root | starts the others; later the small screen |
| web | root | `gluur-web` | port 443 (TCP and UDP) opened by `start`; its state folder; `/dev/nk-srtp` |
| video | root | `gluur-video` | `/dev/cvi-base`, `cvi-sys`, `cvi-vi`, `cvi-vpss`, `cvi-mipi-rx`, `cvi_vc_enc0` (read and write); `/proc/cvitek/vi_dbg`, `/proc/cvitek/vb`; `/dev/mem` |
| input | root | `gluur-input` | the USB keyboard and mouse devices, in a later milestone |

For the image: users and groups with these three names, the six `cvi` nodes with group `gluur-video` and mode 0660, `/dev/nk-srtp` with
group `gluur-web` and mode 0660. `/dev/mem` stays root only. The video role needs it for writing only while it starts (pins, memory
behind the picture), and for reading encoded pictures all the time. The plan is to open it as root and then change to `gluur-video`.
A seccomp filter can limit where in memory it may be mapped. The encoder driver reads `/usr/share/fw_vcodec/coda980.bin` itself.

## Measured on the card with `gluur-bench`

- TLS with `ring`: ChaCha20 14.9 MB/s sending, AES-128-GCM 5.4 MB/s. So the server must prefer ChaCha20.
- Sockets between roles: 40 kB in 0.30 ms, shared memory 0.23 ms. Not worth shared memory.
- Argon2id with 19 MB and 2 passes: 0.72 s.
- WebRTC, 40 kB pictures: 0.30 ms per packet, 0.17 ms of that for packet encryption. Sending by the kernel is not included.
