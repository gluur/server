# Adding a board

A board is the hardware on which the server runs. Everything that depends on it is behind one interface, so the web page, the users, the network, and the updates work the same on every board.

## What a board offers

`crates/gluur/src/boards.rs` lists all boards. Each one implements the trait `Board`:

| Method | What it gives | Without it |
| --- | --- | --- |
| `video` | A `VideoSource`: the signal, and H.264 pictures | Required |
| `video_requests` | The `ioctl` numbers that the video role may use later | The filter refuses all of them |
| `buttons` | `PowerButtons`: power, reset, and the power light | The page shows no buttons |
| `crypto` | A chip that protects video packets | The processor does it |
| `firmware` | A file that a driver reads in the name of the video role | Nothing is copied |
| `video_user` | Another program that uses the video hardware | The server does not look for one |

The traits `VideoSource` and `PowerButtons` are in `crates/gluur-core/src/board.rs`.

The USB keyboard, mouse, and drive need no code for a board. They use the USB gadget interface of Linux, and work wherever the kernel has a USB device controller.

## Adding one

1. If the video goes through Video for Linux (V4L2), use `crates/board-v4l2`. Otherwise, make a crate `crates/board-NAME` and implement `VideoSource` in it.
2. Open every device file in `video`. After that, the video role gives up its rights and can open nothing.
3. List every `ioctl` number that is used later in `video_requests`.
4. Add the name of the board to `find` in `boards.rs`.
5. Run `tools/check.sh`, and then `gluur test-roles` and `gluur test-video 20` on the device.

`next_picture` must return after about the given time, also without a picture. An error ends the capture, and the server tries again later.

## Raspberry Pi

`--board raspberry-pi` takes the picture from one of these:

- **An HDMI HAT** on the camera connector, with a chip that Linux offers as a video device with digital timings, such as the TC358743. The server tells the computer which sizes work: 1920 × 1080 with 30 pictures per second, and 1280 × 720 with 60.
- **A USB capture stick** that follows the USB video class. The server chooses the largest size up to 1920 × 1080 that has at least 20 pictures per second.

The server looks for an HDMI input first. To choose a device, use `--video-input /dev/video0`. To try the encoder and the page without any input, use `--video-input pattern`.

To encode, it uses the chip if the kernel offers an H.264 encoder, as on the Raspberry Pi 4. Otherwise, the processor encodes, which gives fewer pictures per second. To always use the processor, add `--software-encoder on`.

An HDMI HAT writes directly into the memory of the encoder if both drivers support it. If they do not, the server copies each picture and writes that to the log.

This is not supported:

- Power and reset buttons, because the pins depend on what you connect.
- An HDMI HAT on the Raspberry Pi 5. Its camera connector needs more settings than the server makes.
- A system with 32 bits.

### Tests

| What | How |
| --- | --- |
| HDMI input and camera, with the software encoder | In a virtual machine, with `vivid`, the test driver of the kernel: `tools/test-v4l2.sh` |
| Encoder of the chip, with 1920 × 1080 and four smaller sizes | On a Raspberry Pi 4 |
| The whole server with three WebRTC viewers on another computer | On a Raspberry Pi 4, with `--video-input pattern` |
| The Debian package: install, start, upgrade, and remove | In a virtual machine with Debian for ARM: `tools/test-deb.sh` |
| Role separation with separate users | In virtual machines only |
| A real HDMI HAT or capture stick, and pictures that go directly from the HAT to the encoder | **Not yet** |
| Keyboard, mouse, and drive on the USB-C connector | **Not yet** |

On the Raspberry Pi 4 (kernel 6.18), the chip encodes up to 55 pictures per second one after the other, and a picture takes about 32 ms from start to end. At 30 pictures per second, the video role needs 7 % of one processor core. The software encoder makes only 5 pictures per second there.

To measure this on a device with an encoder, build the tests of `board-v4l2` for it, and run them with `--ignored --nocapture chip`.
