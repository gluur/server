# Screen sizes

The computer chooses the size of its screen, and it changes that while it starts. The server follows. This page says which sizes work, how the server finds the right one, and what was tested.

## Sizes that work

| Size | NanoKVM, stock capture driver | NanoKVM, capture driver of Gluur | Raspberry Pi with an HDMI HAT | JetKVM |
|---|---|---|---|---|
| 1920 × 1080, 1600 × 900, 1440 × 900, 1280 × 1024, 1280 × 960, 1280 × 800, 1280 × 720, 1152 × 864, 1024 × 768, 800 × 600, 640 × 480 | Yes | Yes | Yes, and the computer is told so | Yes |
| 1440 × 1080 | Yes | Yes | Yes | Yes |
| 720 × 400, 720 × 480, 720 × 576 | No | Yes | Yes, and the computer is told so | Yes |
| 1360 × 768, 1400 × 1050, 1680 × 1050 | No | Yes | Yes | Yes |
| 1366 × 768 | No | No | Yes | Yes |
| Other sizes up to 1920 × 1080 | If the driver measures the size and the width is a multiple of 32, not tried on a device | The same with a multiple of 8 | Yes | Not tried |
| Larger than 1920 × 1080 | No | No | No | No |

This table says what the server **accepts**. The NanoKVM columns come from tests of the drivers with another program. The server itself showed all 18 sizes on the Cube: the 12 sizes with the stock capture driver, and the other 6 with the capture driver of Gluur. That was with Linux 5.10. With Linux 7.3 and the capture driver of 0.1.0-rc.7, all 18 sizes were complete and straight too.

On the NanoKVM boards, a width that does not suit the capture driver gives a slanted picture, and nothing in the device notices that. So the server never uses such a size. It knows the capture driver of Gluur by the text `nanokvm-vi-yuv-stride-v2` in `/sys/module/soph_vi/version`.

If a size does not work, the page shows a card with two eyes that look over a wall. It says what the computer sends, as far as the board knows that, and recommends 1920 × 1080. The same card, asleep, is there when the computer sends no signal. The page draws it, not the encoder.

- The card waits until the state has stayed the same for 2 seconds, because a computer that changes its size has no signal for a moment.
- Keyboard, mouse and power still work. Without a picture, the whole place of the picture counts as the screen for the mouse.
- An AI agent gets the same facts as text, and never an old picture.

## Following a change on the NanoKVM boards

The capture hardware must be set up for one size. With another size it delivers nothing. The counters of the driver show that the computer sends something, and newer versions of the driver also measure the size that it sends. Older ones do not recover by themselves, even when the old size comes back.

1. The computer sends something, but no picture arrives for two seconds.
2. The video role asks the starting process for a new start with another size.
3. The video role stops capture in order, as it always does, and ends. The other roles go on, and viewers stay connected.
4. A new video role starts with the new size.

The video role cannot do this alone, because it gives up the right to open devices after its start.

### A driver that measures the size

`/proc/cvitek/vi_dbg` then has the lines `VISrcImgWidth` and `VISrcImgHeight`. The server reads that file all the time anyway, for the picture rate, and one reading takes about a second. The measured size counts when both numbers are not 0, they are not the size that is set, no pictures come, and the computer sends something: without a signal the driver still shows the old size.

- The measured size comes next, before the list.
- If it gives no pictures either, the server goes through the list as below, and tries the measured size once in each round.
- A size that is not in the list must be the same in two readings. If the board can take it (see the table above), the server tries it too. Otherwise nothing starts again, and the page names the size and says that it does not work. 1366 × 768 is such a size, because its width is no multiple of 8.

On a Cube with Linux 7.3, for changes to 8 sizes, the size was known after 8 to 10 seconds, and at 1920 × 1080 after 5. The picture came up to 2 seconds later. For 1366 × 768 the page said after 3 seconds that it does not work.

### The list

Without a measured size, the server tries the most likely size first (`COMMON` in `crates/gluur-core/src/sizes.rs`), and each size once. Only the first one, 1920 × 1080, comes again after four sizes: a computer that starts can change to it while it is being tried. If none works, the page says that, and the server goes through the list a second time, because the computer may have changed its size meanwhile. After that, it tries one size per minute, every other time 1920 × 1080. Any gap in the signal starts the list again. When nothing was sent for 5 seconds, the size from before is tried first, because a computer that wakes up most often has the same one.

The server tries sizes only while somebody watches: each start uses the hardware. It tries nothing without a signal.

`Seen::told` in `sizes.rs` is the place for a size that the board knows. It goes before the list when it stayed the same for the time `Pace::steady`: at once for the measured size of the NanoKVM boards, and three seconds normally.

One try takes about 6.4 seconds on the Cube. It was 7.8 seconds before the server left out a wait for a first picture in cases where capture had run for more than 4 seconds without one, and gave up on a size half a second sooner.

The times in this table are without a measured size.

| On the Cube | Time until the size is known |
|---|---|
| From 1920 × 1080 to 1280 × 720, the next in the list | 8 s |
| To 640 × 480, the fifth in the list | 41 to 42 s |
| To 1920 × 1080, when the computer changed to it while it was being tried | 25 s, and 94 s before it got its second chance |
| The last of 12 sizes, with the older and longer tries | 95 s |
| The last of 18 sizes, with the older and longer tries | 142 s |
| The page says that 1366 × 768 does not work, with the older and longer tries | 104 s |

## Tests

| Part | How |
|---|---|
| The search, with every change between two of the 18 sizes, quick changes, gaps in the signal, and unknown sizes | Unit tests with a simulated clock: `sizes.rs` in `gluur-core` |
| The measured size: when it counts, two readings, what follows when it fails | Unit tests with text as the driver writes it: `counters.rs` and `video/tests.rs` in `board-sg2002` |
| Every request to the drivers of the SG2002 with every size, and the memory for it | Unit tests with simulated drivers: `every_size_is_set_everywhere` |
| The whole server, with a simulated board that gets no pictures with a wrong size | `cargo test -p gluur --test sizes` |
| The page: shape of the picture, place of the mouse, messages | In Chromium: `the_page_follows_the_size_of_the_screen` and `the_eyes_say_why_there_is_no_picture` |
| The rights of a video role that was started again | In a virtual machine, as root: `tools/test-root.sh` |
| A real device | On the Cube with Linux 5.10, card tests 15 and 16: all 18 sizes, quick changes, and 1366 × 768. Every picture was straight and complete, no role ended early, and in 9 changes with the shorter tries no right size was given up too soon |
| A real device with the TC358743 | On a JetKVM with Linux 7.3: all 19 sizes with 60 Hz, one after the other. Every picture was straight and complete, with 30 pictures per second |

Not tested on a real device: a cable that is unplugged during a change, a signal that is away for some seconds, and the PCIe card with other sizes.
