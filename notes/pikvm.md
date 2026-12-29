# Gluur on a PiKVM V3 or V4

> [!WARNING]
> Nobody has tried Gluur on a real PiKVM yet. Everything here comes from the public documentation and configuration of PiKVM, and was tested with simulated parts only.

Gluur can run on the hardware of a PiKVM V3, V4 Mini, or V4 Plus. It uses a second SD card, so the system of PiKVM stays as it is. To go back, put its card in again.

## Installing

The steps are in [README.Debian](../packaging/debian/README.Debian), under "On a PiKVM V3 or V4". In short: write Raspberry Pi OS Lite (64-bit) to another card, install the package, add the lines for your model to `config.txt`, and choose the board:

| Model | Board | Lines for `config.txt` |
| --- | --- | --- |
| V3 | `pikvm-v3` | [config-pikvm-v3.txt](../packaging/pikvm/config-pikvm-v3.txt) |
| V4 Mini | `pikvm-v4-mini` | [config-pikvm-v4-mini.txt](../packaging/pikvm/config-pikvm-v4-mini.txt) |
| V4 Plus | `pikvm-v4-plus` | [config-pikvm-v4-plus.txt](../packaging/pikvm/config-pikvm-v4-plus.txt) |

The board knows the pins and the display, so they need no options, and other values are refused. If the Raspberry Pi is not the model that belongs to the board, the server touches no line and says so. It cannot tell a V4 Mini from a V4 Plus, so check the name on the case.

## The fan

> [!CAUTION]
> Gluur does not control the fan of a V3 or V4 Plus. Without a line for it in `config.txt`, it may stand still, and the device can become too hot.

The files above set the fan to full speed. The firmware does that before the system starts, so it does not depend on any program. They also have a quieter setting, with which the kernel sets the speed. Nobody has tried either on a PiKVM. After the first start, look whether the fan turns, and turn the device off if it does not.

If nothing gives the line of the fan a level, the server says so in the log when it starts.

## What works differently

- **Video:** at most 1920 × 1080 with 30 pictures per second, or 1280 × 720 with 60. The hardware of a V4 can receive more.
- **Display:** it has no button. It turns on when the device starts and when something changes, see [when it is on](screen.md#when-it-is-on).
- **USB:** the server switches the USB connection to the computer on at the start and leaves it on.

## Facts and sources

Read on 2026-12-26. No program code of PiKVM was read or used.

Sources: **D3** <https://docs.pikvm.org/v3/>, **D4** docs.pikvm.org/v4, **DG** docs.pikvm.org/gpio, **DE** docs.pikvm.org/edid, **DF** docs.pikvm.org/faq, **SM** and **SP** docs.pikvm.org/v4/v4mini_datasheet.pdf and v4plus_datasheet.pdf,
**C** the configuration files in github.com/pikvm/kvmd, folder `configs` (`kvmd/main/*-hdmi-rpi4.yaml`, `kvmd/fan/*.ini`, `os/boot-config/*.txt`, `os/modules-load`), **RC** the camera page and **RT** the config.txt page of raspberrypi.com, **RO** the README of the
overlays in github.com/raspberrypi/linux, **I** github.com/pikvm/pikvm/issues/1725.

| Fact | V3 (Pi 4) | V4 Mini (CM4) | V4 Plus (CM4) | Source |
| --- | --- | --- | --- | --- |
| HDMI chip | TC358743 | TC358743 | TC358743 | DF, C |
| CSI lanes | 2 (all that a Pi 4 has) | 4 (`4lane=1`) | 4 | RC, C |
| Most | 1920x1080 at 50 | 1920x1200 at 60 | 1920x1200 at 60 | DE, SM, SP |
| Power button | GPIO 23 | 23 | 23 | DG for V3, C for V4 |
| Reset button | GPIO 27 | 27 | 27 | same |
| Power light | GPIO 24 | 4 | 4 | same |
| Disk light | GPIO 22 | 5 | 5 | same |
| USB breaker, high from the start | GPIO 5 | 22 | 22 | C |
| "const1", low from the start | - | GPIO 6 | 6 | C |
| Beacon light | - | GPIO 12 | 12 | C |
| Fan | GPIO 12 (PWM) | none | GPIO 13 (PWM), speed sensor 16 | DG, C |
| Display | I2C on GPIO 2 and 3, 32 high | 128x32 | 128x64, turned by half | DG, DF, SM, C |
| Clock | pcf8563 | pcf8563 | pcf8563 | C |
| Keyboard, mouse, drive | own USB-C port, `dwc2` as device | same | same | D3, D4, C |
| Button on the device | none named | none named | none named | - |

### Concluded, not stated

- High presses, and high means lit: the files of PiKVM turn no pin around, and "inverted" is off unless it is set (DG). The option for ATX itself is not described anywhere.
- The breaker connects USB with a high level: PiKVM sets it high at the start. On V4 its pin rests low, so without a program USB may be disconnected.
- The fan turns faster with more high level, because 27 is the slowest speed in C.

### Contradictions

- V4 Plus: the data sheet says 128x32, and the configuration says 64 lines. We take the configuration, which is newer.
- V4 Mini: an example in DG has the beacon light at GPIO 25, and the configuration has 12. We do not use it.

### Unknown

- The controller and address of the display. SSD1306 at 0x3c is only in a secondary source (deepwiki.com), and is the usual one.
- What the fan does while its pin has no signal. One person says that the fan of a V3 runs at full speed even with a low level (I), without a cause.
- What "const1" does.
- Whether the HAT of V3 has a memory for its name, and any other safe way to recognise a V3 or V4.

## What Gluur does not support

The switch, HDMI passthrough and USB hub of V4 Plus, sound and microphone, serial console, modem slot, beacon light, disk light, 1-Wire and NeoPixel.
