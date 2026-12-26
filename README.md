# Gluur server

A KVM-over-IP server in Rust: see and control a computer from a browser. It is new and not ready for use. So far it runs with a
simulated board only.

## Try it

On a Linux PC with the Rust toolchain:

```sh
cargo run -p gluur -- run --board sim --state /tmp/gluur
```

Open <https://127.0.0.1:8443/>. The browser warns about the certificate, because the server made it itself at the first start; its
SHA-256 is printed so that you can compare. Choose a name and a password. You then see a simulated screen that shows
what you type and where the mouse is. `<state>/sim/sim-input.log` records everything the simulated keyboard and mouse received, `sim-power.log` the power buttons,
`sim-drive.log` the virtual drive, and `sim-network.log` the network settings. The simulator never changes the network of your PC.

## AI agents

Programs such as Claude can use the computer through the Model Context Protocol. Turn it on in the settings under "AI agents", make a token there, and
give the program the command that the page shows. For Claude Code, also copy the folder `skills/gluur` to `~/.claude/skills/`.

Delete the state folder to start again from the setup.

## Parts

| Folder | What it is |
|---|---|
| `crates/gluur` | The program: starts one process per role and passes them their sockets |
| `crates/gluur-web` | The web role: HTTPS, logins, sessions, the live connection |
| `crates/gluur-rtc` | WebRTC for one viewer, and its crypto |
| `crates/gluur-core` | Messages between the roles, the rules for images, the limits for the power buttons, and what a board must offer |
| `crates/board-sim` | The simulated board |
| `crates/gluur-usb` | Keyboard, mice and drive on the USB port, through the gadget framework of Linux |
| `crates/gluur-net` | The network settings: the trial of new ones, DHCP and Wi-Fi with the programs of Linux |
| `crates/gluur-update` | Signed updates, the installed versions, and the way back |
| `crates/board-sg2002` | Boards with the SG2002 chip: capture, H.264, crypto and the power buttons |
| `tools/client` | Test client, and `gluur-peep`, which measures the video from another computer |
| `tools/sign` | `gluur-sign`, which makes updates around a signature from elsewhere. There are no keys for real releases yet, see `notes/signing-keys.md` |
| `page` | The web page, built into the program |
| `skills/gluur` | A skill that tells AI agents how to use the computer through the MCP server of the device. See [notes/mcp.md](notes/mcp.md) |
| `tools/bench` | Measures what a board can do |
| `vendor` | Changed copies of other people's crates, see [vendor/README.md](vendor/README.md) |

## Check it

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
tsc -p page/jsconfig.json
GLUUR_BROWSER=/path/to/chromium cargo test -p gluur --test browser -- --ignored
```

`tools/check.sh` does the first four on the build machine, with a time limit for each.

`tools/test-root.sh` tests the users and rights of the roles in a virtual machine.

`tools/test-hands.sh` tests the USB device, the drive and the power buttons in another one, with a simulated USB port. See
[notes/host-control.md](notes/host-control.md).

`tools/test-net.sh` tests the network settings in a third one, with real programs, a router and a simulated radio. See [notes/network.md](notes/network.md).

`tools/test-import.sh` tests the first settings from the card, `gluur import-config`, with a real FAT partition. See [notes/import.md](notes/import.md).

`tools/test-clients.sh` connects real MCP clients to the simulated board. See [notes/mcp.md](notes/mcp.md).

`tools/build.sh` makes the static program for the board (`riscv64gc-unknown-linux-musl`).

## Licence

BSD-3-Clause, see [LICENSE](LICENSE). The H.264 encoder of the simulated board is MIT, see
[crates/board-sim/LICENSE-MIT](crates/board-sim/LICENSE-MIT). So is the code for the video drivers of the SG2002, see
[crates/board-sg2002/LICENSE-MIT](crates/board-sg2002/LICENSE-MIT).
