# Gluur server

Gluur lets you see and control a computer from a browser, even when its operating system does not run. This server runs on a small device that is plugged into the computer. The device captures the video output and acts as a USB keyboard, mouse, and drive. Such a device is called a KVM over IP.

Gluur is open source, including the [video stack](#open-video-stack): on the NanoKVM boards, our own code replaces the closed video library and the closed firmware of the H.264 encoder.

![The Gluur page in a browser. It shows the screen of a simulated computer, with buttons for keys, power, disk, full screen, and settings.](notes/images/live.png)

## Features

- **Video:** H.264 over WebRTC, with a WebSocket as the fallback. If a firewall is in between, open the [UDP port for WebRTC](notes/network.md#ports) too. You choose between sharp, smooth, and slow network.
- **Control:** keyboard, mouse, touch, and the power and reset buttons. Paste a text, and the device types it for the keyboard layout of the computer. A keyboard on the screen has the keys that yours does not have. One person or program has control at a time, the page says who, and others can watch.
- **Virtual drive:** upload a CD or disk image and start the computer from it.
- **USB speed:** slow at first, so that a BIOS can use the keyboard, and fast when the operating system asks for it. You can also [choose one](notes/host-control.md#speed). This needs our kernel for the NanoKVM boards.
- **Users:** a password and permissions for each user, with optional passkeys and two-factor authentication.
- **AI agents:** an optional server for the Model Context Protocol (MCP), off by default.
- **Screen on the device:** its address, the state, and who is in control, on a small OLED screen with a button, or on a touch screen with colours. It turns off after a time that you choose.
- **Updates:** the page tells you about a new version, and one button installs it. The device looks for one every day only when you allow it.
- **Network:** settings for cable and Wi-Fi. A change that is not confirmed is undone.
- **Name:** administrators can [give the device another name](notes/hostname.md) and with it another `.local` address, if the system around the server supports it.
- **USB drive:** an administrator can restart the device so that the computer at the USB port [gets the SD card as a USB drive](notes/usb-drive.md), on devices that can do it. That computer can then read and change everything on the card.
- **Clock:** the page shows the time of the device and lets you [choose the time servers](notes/time.md), if the system around the server supports it. A device without a right clock can take the time from the browser of an administrator.
- **Certificate:** the device makes its own, takes one that you upload, or gets one from [your own ACME server](notes/acme.md) and renews it.
- **Factory reset:** administrators can [erase all settings](notes/reset.md), if the system around the server supports it.

The server uses HTTPS only. Plain HTTP on port 80 only leads there. Each part of it runs as a separate process with only the rights it needs.

## Open video stack

The picture passes only open code on its way from the drivers to the browser, wherever the device allows that:

| Part | NanoKVM Cube, Lite, and PCIe | Raspberry Pi 4 and PiKVM |
|---|---|---|
| Firmware of the HDMI chip | Closed, stored in the chip | Depends on the HAT or capture stick |
| Capture and encoder drivers | Open, in [`gluur/gluur`](https://github.com/gluur/gluur/tree/main/soc/sg200x) | Open, in Linux |
| Encoder firmware | Written by us, in [`firmware/coda980`](https://github.com/gluur/gluur/tree/main/soc/sg200x/firmware/coda980) | Closed. With `--software-encoder on`, the processor encodes with open code instead |
| Control of capture and encoding | Written by us, in `crates/board-sg2002` | Written by us, in `crates/board-v4l2` |
| WebRTC, server, and page | Written by us, with open libraries | The same |

See also [Open video stack](https://gluur.github.io/docs/project/open-video/) in the documentation.

## Trying it with a simulated computer

You need no KVM device for this. The simulated computer shows what you type and where the mouse is.

### Prerequisites

- A Linux PC with Git and a C compiler
- [Rust, installed with rustup](https://rustup.rs). The first build downloads the pinned version of the compiler.
- [esbuild](https://esbuild.github.io/) 0.25.5 and `gzip`, which put the web page together. Debian 13 has that version in its package `esbuild`. If the program is not in `PATH`, give its path in `GLUUR_ESBUILD`.

### Starting the server

1. Clone the repository:

   ```sh
   git clone https://github.com/gluur/server.git
   cd server
   ```

2. Build and start the server:

   ```sh
   cargo run -p gluur -- run --board sim --state /tmp/gluur
   ```

   When it is ready, it prints its address and the fingerprint of its certificate:

   ```text
   web: listening on https://127.0.0.1:8443
   web: certificate SHA-256 DD:79:50:10:...
   web: there is no user yet: the first visitor of the page makes the administrator
   ```

3. Open <https://127.0.0.1:8443/> in a browser on the same PC.
4. Accept the certificate warning. The server made this certificate itself. To be sure that it is the right one, compare its SHA-256 fingerprint with the one in the output.
5. Choose a name and a password of at least 10 characters. You are now the administrator and see the simulated screen.

To stop the server, press <kbd>Ctrl</kbd>+<kbd>C</kbd>. To begin again from the setup, delete `/tmp/gluur`.

The simulator records what it receives in `/tmp/gluur/sim`: `sim-input.log` for the keyboard and mouse, `sim-held.log` for how many milliseconds each key was down, `sim-power.log` for the power buttons, `sim-drive.log` for the drive, `sim-network.log` for the network settings, and `sim-display.png` for the screen on the device. To press the button of that screen, run `echo > /tmp/gluur/sim/sim-key`. With `--board sim-touch` there is a touch screen with colours: `echo '150 200' > /tmp/gluur/sim/sim-touch` puts a finger on it, and `echo up` lifts it. The simulator never changes the network of your PC.

## Running it on a device

| Board | Value of `--board` | What it needs |
|---|---|---|
| NanoKVM Cube | `nanokvm-cube` | The kernel and drivers from [`gluur/gluur`](https://github.com/gluur/gluur/tree/main/soc/sg200x) |
| NanoKVM PCIe | `nanokvm-pcie` | The same |
| NanoKVM Lite | `nanokvm-lite` | The same. It has no power buttons and no screen |
| PiKVM V3 and V4 (experimental, never tried) | `pikvm-v3`, `pikvm-v4-mini`, or `pikvm-v4-plus` | Another SD card with a 64-bit system. See [Gluur on a PiKVM](notes/pikvm.md) |
| Raspberry Pi 4 (experimental) | `raspberry-pi` | A system with 64 bits, and an HDMI HAT or a USB capture stick |
| JetKVM and Luckfox PicoKVM (in development, never tried on a JetKVM) | `jetkvm` or `picokvm` | The system from [`gluur/gluur`](https://github.com/gluur/gluur). See [the notes](notes/boards.md#jetkvm-and-luckfox-picokvm) |
| GL.iNet Comet PoE (in development, never tried) | `comet-poe` | A Linux system with open drivers for the video. See [the notes](notes/boards.md#glinet-comet-poe) |

No HDMI HAT, capture stick, or power button has been tested with the Raspberry Pi yet. See [Adding a board, and the Raspberry Pi](notes/boards.md#raspberry-pi).

> [!CAUTION]
> Until somebody has done the setup, everybody who can open the page can become the administrator. To prevent that, put an `[admin]` part in `gluur.toml` before the first start. See [First settings from the card](notes/import.md).

For a NanoKVM, write the SD card image from the [releases of `gluur/gluur`](https://github.com/gluur/gluur/releases), and follow the page of your [device](https://gluur.github.io/docs/hardware/). A NanoKVM that already runs Gluur gets new versions with a button in its settings, or from signed [update files](https://gluur.github.io/updates/).

For the Raspberry Pi 4, `tools/build.sh` and `tools/build-deb.sh` make a Debian package. Its [README.Debian](packaging/debian/README.Debian) describes the first start. The package 0.1.0-dev.5 under [Releases](https://github.com/gluur/server/releases) is older: it knows no PiKVM, no power buttons, and no screen on the device. To list all commands and options, run `cargo run -p gluur -- --help`.

## Connecting an AI agent

An agent can see the screen and use the keyboard, mouse, power button, and drive. It never gets more permissions than the user who made its token, and it cannot manage users.

1. In the page, open **Settings** and go to **AI agents**.
2. Under **Let programs in**, enter your password and select **Turn on**.
3. Choose **New token**, and make a token for the agent.
4. Run the command for Claude Code that the page shows, or give the address and the token to another MCP client.
5. If the device made its own certificate, Claude Code does not trust it yet. Follow the steps under **Certificate for Claude Code** on the same page.
6. Optionally, for Claude Code, install the skill that explains how to use the computer safely. Run this in the folder of the repository:

   ```sh
   mkdir -p ~/.claude/skills
   cp -r skills/gluur ~/.claude/skills/
   ```

For the tools, the tokens, and certificates, see [Programs and AI agents](notes/mcp.md) and [the skill](skills/gluur/SKILL.md).

## Status

| Part | State |
|---|---|
| Video, 1920 × 1080 | Works on the NanoKVM |
| Video in 17 other [screen sizes](notes/sizes.md) | Works on the NanoKVM |
| Keyboard, mouse, and drive | Works on the NanoKVM |
| Pasting a text, and Caps Lock | Works on the NanoKVM |
| The SD card as a USB drive | Works on the NanoKVM |
| Time servers from the router | Works on the NanoKVM |
| Screen on the device | Works on the NanoKVM |
| Name of the device, SSH and its keys, in the page | Works on the NanoKVM |
| AI agents | Works on the NanoKVM |
| Updates of the whole system, also with one button | Works on the NanoKVM |
| Going back to the version before, with the button in the page | Not tried on a device yet |
| Updates of the server alone | Not tried on a device yet |
| Looking for updates every day | Not tried on a device yet |
| Reset button | Works on the NanoKVM PCIe |
| Power button | Not tried on a computer yet |
| Network settings and Wi-Fi | Not tried on a device yet |
| Passkeys | Not tried on a device yet |
| Factory reset | Not tried on a device yet |
| Certificate from an ACME server | Not tried on a device yet |
| Video on the Raspberry Pi 4 | The encoder and the page work. The HDMI input was not tried yet |
| Touch screen with colours | Works on the PicoKVM. Not tried on the JetKVM yet |
| Virtual drive images on the memory card of a JetKVM or PicoKVM | Not tried on a device yet |

The automatic tests cover all of these with simulated parts.

The largest screen size is 1920 × 1080. With a size that does not work, such as 1366 × 768 on the NanoKVM boards, the page says what to change. See [screen sizes](notes/sizes.md).

## Project structure

| Folder | Contents |
|---|---|
| `crates/gluur` | The program, which starts one process for each role |
| `crates/gluur-web` | HTTPS, users, sessions, and the MCP server |
| `crates/gluur-rtc` | WebRTC and its encryption |
| `crates/gluur-usb` | The USB keyboard, mouse, and drive |
| `crates/gluur-net` | Network settings, DHCP, and Wi-Fi |
| `crates/gluur-update` | Signed updates and the way back to the version before |
| `crates/gluur-acme` | Getting a certificate from the owner's ACME server |
| `crates/gluur-look` | The check for updates once a day, if you turn it on, and getting a new version from GitHub |
| `crates/gluur-core` | Messages between the roles, and what a board must offer |
| `crates/gluur-screen` | What the screen on the device shows, and when it is on |
| `crates/screen-h264` | The H.264 encoder for boards without one, made for screens |
| `crates/tiny-screen` | Drawing and drivers for tiny displays, usable [without Gluur](crates/tiny-screen/README.md) |
| `crates/board-sg2002`, `crates/board-v4l2`, `crates/board-gpio`, `crates/board-jetkvm`, `crates/board-glinet`, `crates/board-rockchip`, `crates/board-sim` | The boards with the SG2002 chip, the video and the buttons of the Raspberry Pi, the extension boards of the JetKVM, the power extension and the video encoder of the GL.iNet Comet, and the simulated board |
| `page` | The web page. The build makes one file of its JavaScript, and puts the page into the program |
| `skills` | The skill for AI agents |
| `tools` | Builds, tests, a test client (`gluur-peep`), and a program that signs updates (`gluur-sign`) |
| `vendor` | [Changed copies of other people's code](vendor/README.md) |
| `notes` | How each part works, and test results |

## Developing

Run these checks before you commit. `cargo deny check` needs [cargo-deny](https://github.com/EmbarkStudios/cargo-deny).

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

The tests of the page need Chromium:

```sh
GLUUR_BROWSER=/path/to/chromium cargo test -p gluur --test browser -- --ignored
```

The scripts in `tools` build the program for the device and run more tests in virtual machines. They expect the build machine of the project, so they do not work elsewhere without changes.

## Further reading

To use a device, read the [documentation](https://gluur.github.io/docs/). These notes are for developers:

| Subject | Notes |
|---|---|
| Users and access | [Users and permissions](notes/users.md), [two-factor authentication](notes/codes.md), [SSH, its keys, and the password of root](notes/ssh.md), [programs and AI agents](notes/mcp.md) |
| Settings | [The settings in the page](notes/settings-page.md), [first settings from the card](notes/import.md), [the name of the device](notes/hostname.md), [network](notes/network.md), [clock](notes/time.md), [factory reset](notes/reset.md) |
| Certificates | [HTTPS: certificate and key exchange](notes/tls.md), [certificates from an ACME server](notes/acme.md) |
| The attached computer | [Keyboard, mouse, virtual drive, and power](notes/host-control.md), [screen sizes](notes/sizes.md), [slow networks and video quality](notes/slow-networks.md) |
| The device | [The screen on the device](notes/screen.md), [the SD card as a USB drive](notes/usb-drive.md), [the memory card of a device with eMMC](notes/card.md) |
| Updates | [Updates of the whole system](notes/system-updates.md), [the keys that sign releases](notes/signing-keys.md) |
| Boards | [Adding a board, and the Raspberry Pi](notes/boards.md), [Gluur on a PiKVM V3 or V4](notes/pikvm.md), [the extension boards](notes/extension-boards.md), [ARM with 32 bits](notes/arm32.md) |

The files `notes/milestone-*.md` and `notes/card-*.md` with a number are results of tests from the first days of development. They say what was so on their date.

## License

Gluur is available under the [BSD 3-Clause License](LICENSE).

The letters on touch screens with colours are outlines from the font Inter, under the [SIL Open Font License 1.1](crates/tiny-screen/fonts/LICENSE).

The copy of `dimpl` is under the MIT License or the Apache License 2.0, as described in [vendor](vendor/README.md).
