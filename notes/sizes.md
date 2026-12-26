# Screen sizes

The computer chooses the size of its screen, and it changes that while it starts. The server follows. This page says which sizes work, how the server finds the right one, and what was tested.

## Sizes that work

| Size | NanoKVM, stock capture driver | NanoKVM, capture driver of Gluur | Raspberry Pi with an HDMI HAT |
|---|---|---|---|
| 1920 × 1080, 1600 × 900, 1440 × 900, 1280 × 1024, 1280 × 960, 1280 × 800, 1280 × 720, 1152 × 864, 1024 × 768, 800 × 600, 640 × 480 | Yes | Yes | Yes, and the computer is told so |
| 1440 × 1080 | Yes | Yes | Yes |
| 720 × 400, 720 × 480, 720 × 576 | No | Yes | Yes, and the computer is told so |
| 1360 × 768, 1400 × 1050, 1680 × 1050 | No | Yes | Yes |
| 1366 × 768 | No | No | Yes |
| Larger than 1920 × 1080 | No | No | No |

This table says what the server **accepts**. The NanoKVM columns come from tests of the drivers with another program (video-interface.md, 5.7 and OBS-2026-12-26-251 to -254). The server itself showed these on the Cube, with the stock capture driver: 1920 × 1080, 1280 × 720, 1024 × 768, 800 × 600, 640 × 480, 1280 × 1024, 1600 × 900, 1440 × 900, 1280 × 800, and 1280 × 960.

On the NanoKVM boards, a width that does not suit the capture driver gives a slanted picture, and nothing in the device notices that. So the server never uses such a size. It knows the capture driver of Gluur by the text `nanokvm-vi-yuv-stride-v2` in `/sys/module/soph_vi/version`.

If a size does not work, the page shows a card with two eyes that look over a wall. It says what the computer sends, as far as the board knows that, and recommends 1920 × 1080. The same card, asleep, is there when the computer sends no signal. The page draws it, not the encoder.

- The card waits until the state has stayed the same for 2 seconds, because a computer that changes its size has no signal for a moment.
- Keyboard, mouse and power still work. Without a picture, the whole place of the picture counts as the screen for the mouse.
- An AI agent gets the same facts as text, and never an old picture.

## Following a change on the NanoKVM boards

The capture hardware must be set up for one size. With another size it delivers nothing, and it does not recover by itself, even when the old size comes back. The counters of the driver show only that the computer sends something.

1. The computer sends something, but no picture arrives for two seconds.
2. The video role asks the starting process for a new start with another size.
3. The video role stops capture in order, as it always does, and ends. The other roles go on, and viewers stay connected.
4. A new video role starts with the new size.

The video role cannot do this alone, because it gives up the right to open devices after its start.

The server tries the most likely size first (`COMMON` in `crates/gluur-core/src/sizes.rs`), and each size once. Only the first one, 1920 × 1080, comes again after four sizes: a computer that starts can change to it while it is being tried. If none works, the page says that, and the server goes through the list a second time, because the computer may have changed its size meanwhile. After that, it tries one size per minute, every other time 1920 × 1080. Any gap in the signal starts the list again. When nothing was sent for 5 seconds, the size from before is tried first, because a computer that wakes up most often has the same one.

The server tries sizes only while somebody watches: each start uses the hardware. It tries nothing without a signal.

`Seen::told` in `sizes.rs` is the place for a size that the board can read from its receiver. It counts when it stayed the same for three seconds, and then goes before the list. The boards do not use it yet, because no specification says how to read it.

One try took 7.8 seconds on the Cube (card test 15). About 2 seconds of that were a wait for a first picture before capture stops, although capture had run for more than 4 seconds without one. That wait is now left out in this case, and the server gives up on a size half a second sooner. So a try should take a little over 5 seconds; this is calculated, not measured.

## Tests

| Part | How |
|---|---|
| The search, with every change between two of the 18 sizes, quick changes, gaps in the signal, and unknown sizes | Unit tests with a simulated clock: `sizes.rs` in `gluur-core` |
| Every request to the drivers of the SG2002 with every size, and the memory for it | Unit tests with simulated drivers: `every_size_is_set_everywhere` |
| The whole server, with a simulated board that gets no pictures with a wrong size | `cargo test -p gluur --test sizes` |
| The page: shape of the picture, place of the mouse, messages | In Chromium: `the_page_follows_the_size_of_the_screen` and `the_eyes_say_why_there_is_no_picture` |
| The rights of a video role that was started again | In a virtual machine, as root: `tools/test-root.sh` |
| A real device | On the Cube, card test 15: ten sizes one after another, with one viewer. Every picture was straight and complete, and no role ended early. A wrong size gave no picture in the two cases tried, and the right size worked at once afterwards |

Open for a real device: the shorter tries, the other sizes, and the PCIe card.
