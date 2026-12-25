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

Both pass with the simulated board on the build machine. Not yet run on a card.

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
