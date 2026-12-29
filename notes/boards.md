# Adding a board

A board is the hardware on which the server runs. Everything that depends on it is behind one interface, so the web page, the users, the network, and the updates work the same on every board.

## What a board offers

`crates/gluur/src/boards.rs` lists all boards. Each one implements the trait `Board`:

| Method | What it gives | Without it |
| --- | --- | --- |
| `video` | A `VideoSource`: the signal, and H.264 pictures | Required |
| `video_requests` | The `ioctl` numbers that the video role may use later | The filter refuses all of them |
| `buttons` | `PowerButtons`: power, reset, and the power light | The page shows no buttons |
| `button_requests` | The `ioctl` numbers that the input role may use later for the buttons | The filter refuses all of them |
| `pins` | The pins of the buttons, if they are always the same | The owner chooses them, or the board opens them itself |
| `start` | Lines of the board that must keep one level while the server runs | Nothing is touched |
| `usb_help` | What to do so that the USB port can be a device | The log says only that there is none |
| `has_power` | Power control: the page, the permission `power` and the tool for programs exist. If not, nobody looks for buttons | The board can have it |
| `has_free_pins` | The owner chooses the pins, with `crates/board-gpio` | The board has fixed buttons |
| `shares_buttons`, `shared_buttons` | Only the starting process can open the buttons, and gives a copy to the input role | The input role opens them itself |
| `screen`, `display` | A tiny display: its size and place, and the opened display | There is no role for it, and the page does not offer its settings |
| `glass`, `touch` | The same for a touch screen with colours | An error, and no role for it |
| `device_button` | The button of that display | The display wakes only for changes |
| `crypto` | A chip that protects video packets | The processor does it |
| `firmware` | A file that a driver reads in the name of the video role | Nothing is copied |
| `video_user` | Another program that uses the video hardware | The server does not look for one |
| `systems` | Two complete systems, so that an update can replace the whole system. See [system updates](system-updates.md) | Updates of the server alone |

The traits `VideoSource`, `PowerButtons`, and `DeviceButton` are in `crates/gluur-core/src/board.rs`.

The USB keyboard, mouse, and drive need no code for a board. They use the USB gadget interface of Linux, and work wherever the kernel has a USB device controller.

## Adding one

1. If the video goes through Video for Linux (V4L2), use `crates/board-v4l2`. Otherwise, make a crate `crates/board-NAME` and implement `VideoSource` in it.
2. Open every device file in `video`. After that, the video role gives up its rights and can open nothing.
3. List every `ioctl` number that is used later in `video_requests`.
4. Add the name of the board to `find` in `boards.rs`.
5. Run `tools/check.sh`, and then `gluur test-roles` and `gluur test-video 20` on the device.

`next_picture` must return after about the given time, also without a picture. An error ends the capture, and the server tries again later.

## NanoKVM Lite

`nanokvm-lite` has the hardware of the Cube without power control and display. The device cannot say that it is a Lite, so the image chooses the name. It uses the code of the Cube
for video, keyboard, mouse, drive, network and the two systems. `has_power` is false and it has no display, so no process for a display starts and no line for buttons is opened,
even if it is there. `sim-lite` is the same for the simulator.

It is tested with `sim-lite` in `crates/gluur/tests/lite.rs` and in a browser, and `nanokvm-lite` in the virtual machine of `tools/test-hands.sh`, where the
lines for the buttons are there and stay as they are.

## Raspberry Pi

`--board raspberry-pi` takes the picture from one of these:

- **An HDMI HAT** on the camera connector, with a chip that Linux offers as a video device with digital timings, such as the TC358743. The server tells the computer which sizes work. It recommends 1920 × 1080 with 30 pictures per second, and 1280 × 720 with 60. See [screen sizes](sizes.md) for the others.
- **A USB capture stick** that follows the USB video class. The server chooses the largest size up to 1920 × 1080 that has at least 20 pictures per second.

The server looks for an HDMI input first. To choose a device, use `--video-input /dev/video0`. To try the encoder and the page without any input, use `--video-input pattern`.

To encode, it uses the chip if the kernel offers an H.264 encoder, as on the Raspberry Pi 4. Otherwise, the processor encodes, with our own encoder for screens, `crates/screen-h264`. To always use the processor, add `--software-encoder on`.

An HDMI HAT writes directly into the memory of the encoder if both drivers support it. If they do not, the server copies each picture and writes that to the log.

This is not supported:

- An HDMI HAT on the Raspberry Pi 5. Its camera connector needs more settings than the server makes.
- A system with 32 bits.

### Keyboard, mouse, and drive

The computer connects to the USB-C connector of the Raspberry Pi 4, which must work as a device:

1. In `/boot/firmware/config.txt`, add the line `dtoverlay=dwc2,dr_mode=peripheral`, and delete a line `otg_mode=1`.
2. Load the module `libcomposite` at each start. The Debian package does that.
3. Restart the Raspberry Pi.
4. Add `--usb-id VENDOR:PRODUCT` with numbers that you may use. The project has none of its own yet.

If the port is not ready, the log says what is missing. The same connector is the power supply, so you need a cable or adapter that takes the power from somewhere else. Nobody has tried this on a real Raspberry Pi yet.

### Power and reset buttons

The buttons are off until you say where they are connected, because a HAT can use the same pins.

> [!WARNING]
> Never connect a pin of the Raspberry Pi directly to the computer. The front panel header of a mainboard can have 5 V, and the pins take 3.3 V at most. Always put an optocoupler, or a relay made for 3.3 V, between them, also for the power light. Do the wiring while both devices are without power.

This wiring works with the options below. The numbers are the same as in the [DIY build of PiKVM](https://docs.pikvm.org/v2/), so you can keep the wiring of such a build.

| For | GPIO | Pin on the header | Wiring |
| --- | --- | --- | --- |
| Power button | 23 | 16 | GPIO → input + of an optocoupler. Input − → 390 Ω → ground. The output goes to the two power button pins of the mainboard |
| Reset button | 27 | 13 | The same with a second optocoupler, to the two reset button pins |
| Power light | 24 | 18 | Power LED + of the mainboard → 390 Ω → input + of a third optocoupler. Input − → power LED −. The output is between 3.3 V (pin 1) and the GPIO, and 4.7 kΩ goes from the GPIO to ground |

Ground is on pin 6, 9, 14, 20, 25, 30, 34, and 39. PiKVM names suitable parts, such as the OMRON G3VM-61A1, and asks for relays that a high level switches on.

    gluur run --board raspberry-pi --power-button 23 --reset-button 27 --power-light 24 …

- Each option can be left out. The page shows only the buttons that are there. Without a power light, it says that it cannot see whether the computer is on.
- If a low level presses the button or means that the light is on, add `:low`, for example `--power-button 23:low`.
- Use the GPIO numbers, not those of the pins on the header. GPIO 2 to 27 are possible.
- The server finds the header by the name of its GPIO chip. If a pin is wrong, given twice, or in use, the log says why, and the server runs without buttons.
- Linux does not always know that a HAT uses a pin. Check the documentation of your HAT, for example for sound, which often uses GPIO 18 to 21.

**While the server does not run,** for example while the Raspberry Pi starts, no program holds the pins, and the chip pulls each one up or down. On the Raspberry Pi 4, GPIO 0 to 8 rest at a high level, and GPIO 9 to 27 at a low one (data sheet of the BCM2711, section 5.3). So for a button that is pressed by a high level, use GPIO 9 to 27, as above. With `:low`, use GPIO 4 to 8. Otherwise, the button can be down until the server runs, which can turn the computer off. The log warns about that. A line such as `gpio=23=op,dl` in `config.txt` sets a pin earlier, but only some seconds after the power comes.

**When a button comes up again,** with pins that follow this advice:

| What happens | The button |
| --- | --- |
| The press is over, or the server ends or restarts | Comes up |
| The process that presses is killed or hangs | The starting process lets go: at once, or after 7.5 s |
| The starting process is killed | The process that presses lets go |
| All processes are killed at the same moment, during a press | Probably comes up, but this is not certain: Linux does not promise the level of a pin that nobody holds. It comes up at the latest when the server starts again, or the Raspberry Pi restarts |
| The Raspberry Pi restarts or loses power | Comes up, and the pins rest until the server runs |

### Display with a button

A tiny OLED display with an SSD1306 or SH1106 chip can show the address and the state. It is off until you turn it on with options, and the server never searches for one.

| Display | Pin on the header |
| --- | --- |
| VCC | 1 (3.3 V) |
| GND | 9 |
| SDA | 3 |
| SCL | 5 |

A button is optional. Connect it between a free GPIO pin and ground, and add `:low` to its number. The server turns on the pull-up resistor inside the chip, so you need no other one.

1. Do the wiring while the Raspberry Pi is without power. Check the names on the display, because some have VCC and GND the other way around.
2. Turn on I2C with `sudo raspi-config`, under **Interface Options**.
3. Add the options, for example for a button on GPIO 17:

       gluur run --board raspberry-pi --screen ssd1306 --screen-button 17:low …

| Option | Meaning | Default |
| --- | --- | --- |
| `--screen` | `ssd1306`, `sh1106`, or `off` | `off` |
| `--screen-size` | Width and height in pixels | `128x64` |
| `--screen-bus` | The I2C bus | `/dev/i2c-1` |
| `--screen-address` | The address of the display | `0x3c` |
| `--screen-button` | A GPIO, with `:low` if a low level is a press, or `NAME:CODE` of a key on an input device | None |
| `--screen-upside-down` | `on` turns the picture by half a turn | `off` |
| `--screen-first-page` | For a display with 64x32 pixels that stays dark: the page of the memory at the top, 0 to 4 | `4`, or `0` with `--screen-upside-down on` |

To try it, stop the server and run `gluur test-screen 10` with the same options. It draws a frame and a large sign, and says when the button is pressed and released. If the picture is shifted by two pixels, try the other chip.

GPIO 2 and 3 belong to the display, so they cannot be used for the power and reset buttons then.

### Tests

| What | How |
| --- | --- |
| HDMI input and camera, with the software encoder | In a virtual machine, with `vivid`, the test driver of the kernel: `tools/test-v4l2.sh` |
| The software encoder in a browser | Over WebRTC and without it, in Chromium on Linux: `tools/test-browser.sh`. A recording, with the hardware decoder of a Mac |
| Encoder of the chip, with 1920 × 1080 and four smaller sizes | On a Raspberry Pi 4 |
| The whole server with three WebRTC viewers on another computer | On a Raspberry Pi 4, with `--video-input pattern` |
| The Debian package: install, start, upgrade, and remove | In a virtual machine with Debian for ARM: `tools/test-deb.sh` |
| Buttons: start, press, hold, light, killed processes, and pins in use | In a virtual machine, with `gpio-sim`, the GPIO simulator of the kernel: `tools/test-gpio.sh` |
| Buttons on real pins | **Not yet** |
| Display and its button | In a virtual machine, with a simulated display on a simulated I2C bus: `tools/test-screen.sh` |
| The lines of a PiKVM | In a virtual machine, with `gpio-sim`: `tools/test-gpio.sh` and `tools/test-screen.sh` |
| A real PiKVM | **Not yet** |
| A real display | **Not yet** |
| Role separation with separate users | In virtual machines only |
| A real HDMI HAT or capture stick, and pictures that go directly from the HAT to the encoder | **Not yet** |
| Keyboard, mouse, and drive on the USB-C connector | **Not yet** |

On the Raspberry Pi 4 (kernel 6.18), the chip encodes up to 55 pictures per second one after the other, and a picture takes about 32 ms from start to end. At 30 pictures per second, the video role needs 7 % of one processor core.

The software encoder was measured alone on the Raspberry Pi 4, without capturing and sending: 47 to 120 pictures per second at 1920 × 1080, with three threads. The whole server with it was **not yet** tried on a Raspberry Pi. It needs an even width and height, from 16 to 4096. It makes a complete picture only when a viewer asks, and that one is large: up to 400 kB for the test picture. So a slow network recovers badly with it.

To measure this on a device with an encoder, build the tests of `board-v4l2` for it, and run them with `--ignored --nocapture chip`.

## JetKVM and Luckfox PicoKVM

> [!NOTE]
> Nobody has run this on a real JetKVM yet. Our image for both, in `gluur/gluur`, has the Linux system with open drivers for the video. It has only started in a virtual machine. `tools/build.sh` does not make the server for ARM with 32 bits yet; `tools/arm` does it on our build machine.

`--board jetkvm` and `--board picokvm` are the same, but for updates of the system: those are made for one of the two. The server takes the video through V4L2, like the Raspberry Pi. The touch screen of the device is on, with `/dev/fb0`, the backlight and the touch panel from the kernel. `--screen off` leaves it dark, and `--screen-upside-down on` turns it. See [the screen on the device](screen.md).

Both devices have storage of their own, and a memory card is optional. See [the memory card](card.md).

### Power and reset buttons

They need the ATX extension board of the JetKVM. Add `--atx-board on` when it is connected.

> [!WARNING]
> Use this option only with the ATX board. The server sends commands to that connector, and another device there, such as the serial console of a computer, would receive them.

The server shows the buttons only if the board answers when the server starts. After you connect it later, restart the server.

The ATX board has no time limit of its own: a button that is down stays down until a program lets go of it.

| What happens during a press | The button |
| --- | --- |
| The press is over, or the server ends or restarts | Comes up |
| The process that presses is killed or hangs | The starting process lets go: at once, or after 7.5 s |
| The starting process is killed | The process that presses lets go |
| All processes are killed at the same moment, or the system stops | **Stays down** until the server starts again, or the board loses power. The computer can turn off |

The DC extension board, which switches the supply of a small computer, has code in `crates/board-jetkvm`, but the server does not use it yet.

What is known about both boards is in [the fact sheet](extension-boards.md). `tools/test-gpio.sh` tests the buttons with the whole server in a virtual machine, with a simulated ATX board. The same steps passed in a virtual machine for ARM with 32 bits.

## GL.iNet Comet PoE

> [!NOTE]
> In development. Nobody has run this on a real Comet yet. It needs a Linux system with open drivers for the video.

`--board comet-poe` takes the picture of the input through V4L2, like the Raspberry Pi.

The encoder of its chip, the RV1126B, has no V4L2 driver. The program uses Rockchip's library `mpp` for it, which is open source (Apache-2.0 or MIT), with the driver `/dev/mpp_service` in Rockchip's kernel. This part is in `crates/board-rockchip`.

- The library is only in a program that was built with it: `tools/mpp/build.sh aarch64`, and then `GLUUR_MPP=$NK/comet/mpp-aarch64 cargo build -p gluur --features mpp --target aarch64-unknown-linux-musl`. Such a program must come with the licence of `mpp`. Without the library the processor encodes.
- `mpp` normally starts itself in every program that contains it and opens devices. Ours only starts when the role for the video asks for it. After that this role opens nothing more.
- The test `cargo test -p board-rockchip --features simulated` runs the real library with a driver that does not exist. It shows the order of the steps, the parameters and what the library opens. It says nothing about the picture, the speed or the real driver.

### Power and reset buttons

They need the power extension GL-ATXPC, in a USB port of the device. The server finds it by its USB number, so there is no option for it.

- The buttons are there only if the extension answers when the server starts. After you connect it later, restart the server.
- If it is pulled out and plugged in again, the first press fails and the next one works.
- The extension ends each press by itself, also when the server is killed. A press cannot be cut short.

What is known about it is in [the fact sheet](extension-boards.md).
