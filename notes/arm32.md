# The server on ARM with 32 bits

State: 2026-12-26, first with server `ef81f0a`, later up to `73f0998`, target `armv7-unknown-linux-musleabihf`, tests on the build machine.
The scripts are in `tools/arm`; `env.sh` there has the settings.

| Crate | Tests that pass in the emulator |
|---|---|
| `gluur-core` | 24 |
| `gluur-usb` | 14 |
| `board-sim` | 12 |
| `board-v4l2` | 13, and 3 that need an encoder or only measure |
| `gluur-net` | 10 |
| `gluur-update` | 17 |
| `gluur-rtc` | 24 |
| `gluur-web` | 62 |
| `board-jetkvm` | 12 |

QEMU user mode passes system calls on to a PC. It says nothing about drivers, seccomp, or speed. So there is a virtual machine too, `tools/arm/vm-arm.sh`:

| Mode | Debian's Linux 6.12 | Our Linux 7.3.11 |
|---|---|---|
| `roles`: what every role cannot do | passed | passed |
| `server`: 30 pictures per second, three viewers | passed | passed |
| `video`: HDMI input and camera of `vivid` | passed | passed |
| `parts`: an HDMI input in several parts, with our test driver | not possible | passed |
| `atx`: the ATX board of the JetKVM, simulated | passed | passed |
| `drive`: the virtual drive | passed | passed |
| `glass`: the touch screen with colours, 240x300 and 240x240 | not possible | passed |
| `update`: a good update, and a broken one that goes back | passed | not run |

Speed on the real chip is **open**.

## The filter for system calls

1. `seccompiler` 0.5.0 does not know ARM with 32 bits. We build the filter for RISC-V and replace the one comparison that names the processor. It is checked, and if that place is not as expected the filter is refused.
2. ARM has other calls: `mmap2`, `_llseek`, `fstat64`, the `*_time64` family and others. The rule against memory that can run as a program is on `mmap2` too.
3. musl also needs the old calls with short times, and `open`, `send`, `recv`, `mkdir`, `rename`, `unlink`, `rmdir` and `poll`.
4. The number of a refused call is at offset 16 of `siginfo_t`, not 24.
5. The filter for 32 bits is **security relevant and has had no separate review**.

## What was not tested

- Encoders that take pictures only as `NV12`: unit tests only, never a real encoder.
- HDMI inputs in several parts (media controller): only our own test driver, `soc/rv1106/tests/vm/parts` of `gluur/gluur`. Not the real drivers, not pictures that go directly into the memory of an encoder chip. `vimc` has no HDMI timings.
- The kernel has no pad number for timings, so they always go to pad 0 of the receiver. That is right for the TC358743; a receiver with several inputs would need more.
- `tools/test-screen.sh` did not run on ARM: it needs a kernel with `gpio-sim` and `cuse`.

The WebRTC library `str0m` 0.26 panics if the clock is less than an hour after the start of 1970. We saw it in the test client. The start of the system should set the clock to at least the date of the build.
