# Fact sheet: the ATX board and the DC board

Everything that `crates/board-jetkvm` knows about these boards, and where it is from. All facts were read on 2026-12-26.

| | Source | Version |
|---|---|---|
| A | github.com/jetkvm/atx-extension-firmware, `jetkvm-atx.c` | 8e382504 |
| D | github.com/jetkvm/dc-extension-firmware, `jetkvm-dc.c` | cb7e5397 |
| K | github.com/jetkvm/kvm, `serial.go` | cf8ff735 |

**Who read what.** The same session read A, D and K and then wrote the crate. So this is no clean room with two sides. The words below are what one must send to the boards; nobody can choose others. No code was copied or translated.

## The line

| Fact | Used in | Source |
|---|---|---|
| `/dev/ttyS3` | not in the crate, the caller gives the path | K 20 |
| 115200 bits/s, 8 bits, no parity, 1 stop bit, no flow control | `port.rs`, `open` | A 9, 78-79; D 12, 335-336; K 375 |
| A command is one line that ends with `\n`. A `\r` would make it unknown | `port.rs`, `send` | A 22-41, 54; D 103-125, 138 |
| Unknown lines, also empty ones, do nothing | `port.rs`, `send` begins with an empty line | A 22-41; D 103-125 |
| The board cuts a line after 127 bytes | nothing depends on it, our commands are shorter | A 18, 49-59; D 81, 133-143 |
| There is no answer to a command. The next report shows what happened | all | A 22-41; D 103-125 |

## ATX

| We send | It does | Source |
|---|---|---|
| `BTN_PWR_ON` / `BTN_PWR_OFF` | power button down / up | A 33-40 |
| `BTN_RST_ON` / `BTN_RST_OFF` | reset button down / up | A 25-32 |

| Fact | Source |
|---|---|
| A report is four digits and `\n`: disk light, power light, reset button, power button | A 129 |
| Button: `1` is down | A 27, 35, 115-116; K 159-160 |
| Light: `0` is on. The inputs have a pull-up | A 95, 99; K 157-158 |
| A report comes at each change, looked at every 10 ms, and otherwise about every second | A 121-146 |
| Both buttons are up when the board starts | A 86-92 |
| **There is no time limit for a button that is down** | A 22-41, no such code in the file |

## DC

| We send | It does | Source |
|---|---|---|
| `PWR_ON` / `PWR_OFF` | switches the supply | D 106-113 |
| `RESTORE_MODE_OFF` / `RESTORE_MODE_ON` / `RESTORE_MODE_LAST_STATE` | after a power cut: off / on / as before | D 114-121, 347-353 |
| `VERSION`, not used by us | answers `EXTVER;` and a name and a version, with `;` between | D 90-101, 122 |

| Fact | Source |
|---|---|
| A report is `on;mV;mA;mW;after` and `\n`. The three in the middle have two digits behind the point | D 376 |
| `after`: `0` off, `1` on, `2` as before | D, `flash_store.h` 11-13 |
| Older boards leave out `after` | K 254-261 |
| A report every second. Instead of it a line that begins with `Error reading ` if the meter does not answer: then nobody knows whether the supply is on. Commands still work | D 362-383, and the text of a real board |

## Our own choices

- Nothing is known after 3.5 seconds without a report: three reports are missing then. (JetKVM waits 10 seconds, K 29. We did not take that.)
- Only one button at a time, both released at the start, and the starting process watches the reports. These follow from the missing time limit.

## Not known

Nobody has tried the ATX board.

A real DC board, 2027-01-01, on the microSD model: its version is `EXTVER;jetkvm-dc;0.2.0`, and it says `Error reading ina` every second with
only 5 V at its USB-C port and nothing at its DC input. It gave the JetKVM its power that way. The same with 16.8 V at the
DC input alone, after a new start of the board; it gave the JetKVM its power that way too. So its meter does not answer at all. Others saw that with a supply too: github.com/jetkvm/dc-extension-firmware, issue 7.

# Fact sheet: the power extension of the GL.iNet Comet (GL-ATXPC)

Everything that `crates/board-glinet` knows about it, and where it is from. Read on 2026-12-28.

| | Source | What was read |
|---|---|---|
| P | github.com/dsetareh/glkvm-atx-pikvm | the README only. It says that an AI wrote it, with facts from the program of the maker |
| G | docs.gl-inet.com/kvm/en/user_guide/gl-atx-board | the guide of the maker |

**Who read what.** Nobody of us read the code of P or of the maker. No other source confirms the commands.

| Fact | Source |
|---|---|
| Its own USB cable, number `1209:c550`, a serial line `/dev/ttyACM*` | P |
| It answers each command with `RCV: ` and the command | P |

| We send | It does | Source |
|---|---|---|
| `GET_POWER_STATE` | then a line with `0` off, `1` on, `2` sleep, from the power light | P |
| `POWER_SW` | short press, about 0.5 s | P |
| `POWER_SW_FORCE <ms>` | long press with this time | P |
| `POWER_RESET` | reset press | P |
| `UPDATE` | starts its loader. **We never send it** | P |

There is no light of the disk.

## Our own choices

- Before anything is sent, the USB number is checked. Two extensions at once are an error, because they can belong to different computers.
- No empty line goes first. It could complete a command that another program left half written, and one command starts the loader.
- A dark light means "off" only after it was on once, because the extension cannot say whether the light is connected.
- The board ends each press, so the starting process does not watch it. A process that was taken over could press again and again, as with every
  board, and could also send `UPDATE`.

## Not known

Nobody has tried any of this on a real extension. Whether the time of a long press has a limit, and what an unknown command does, is open.
