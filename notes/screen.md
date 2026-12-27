# The screen on the device

The role `screen` (user 8106) shows the address, the state, and who is in control on a tiny display. It is there only if the board has a display. The pages are in `crates/gluur-screen`, and the drawing and the drivers in `crates/tiny-screen`.

## What it may do

- It opens one I2C bus and the button, and then gives up its rights. It sees no files, and its filter allows no more devices, connections or programs.
- It uses one address on that bus and never searches. The other addresses can belong to chips that must not be touched.
- The starting process tells it the name and address of the device. The web role tells it counts and states: whether the setup is done, whether there is a picture, how many people watch, and for how long somebody has control. It never gets names of users, passwords, tokens, or codes.
- The button only wakes the display and changes the page. It has no way to the attached computer.

## When it is on

It is on for the chosen time after the start, after a press, and after a change that a person at the device needs to see: a new address, or somebody taking control. A new viewer and the end of the setup do not wake it. Off means that the display itself is switched off.

The first press on a dark display only wakes it. A press on a lit one goes to the next page.

The time is 1, 5, 15, or 60 minutes, or never. It is in the page for people who may change settings, and in `gluur.toml` as `[screen] off_after`. With "never", an OLED display burns in: what it always shows stays visible.

The role keeps the time itself, with the monotonic clock, so a changed date does not matter. It needs neither the web nor the network role for the time and the button.

## The name

The display shows a name only if the system says that it announces it. The host name is not enough: on our own system it is made for each device, such as `gluur-1a2b`, while the network knows the device as `gluur.local`, or as `gluur-2.local` if there is another one.

The system writes the name into a file and gives the server its path with `--name-file FILE`:

- It holds one line with the complete name, such as `gluur.local`. Letters, digits, `-` and `.` are allowed, 70 characters at most.
- It may appear, change and disappear at any time. The server reads it every 2 s. Write a new file next to it and rename that, so that the server never sees half a name.
- Remove it, or leave it empty, while nothing is announced.

Without the option, without the file, or with something else in it, the display shows only the address. With only an IPv6 address and no name, it says `IPV6 ONLY`.

The page never shows a name of the device. The certificate is made once, at the first start, for `gluur.local`, the host name, and the host name with `.local`. It does not follow later names, because a new one would have another fingerprint, and browsers and programs that trust the old one would warn. For another name, give the server your own certificate.

## When something is wrong

Nobody waits for the display. The messages to the role are dropped if it does not read them. If the display does not answer, the role tries again after 10 s, then less and less often up to 5 minutes, and at each press of the button. The page says that the display does not work.

A driver that hangs can hold the process in the kernel, where nothing can end it. The server then leaves it behind when it stops, and does not wait.

## Tests

`tools/test-screen.sh` runs the real program in a virtual machine, with a display made by CUSE and a key made by uinput (`gluur-peep glass`). It also makes the display vanish and hang.

`gluur test-screen SECONDS` is for a person in front of the device. No other program may use the display then. A display with 64x32 pixels shows only half of the memory of its chip. The test draws a frame and a large sign, `F0` or `F4`, into one half after the other, while the other half stays dark. If only the second sign is visible, use its number with `--screen-first-page`.

The whole memory is cleared before the display goes on, so a wrong setting shows nothing instead of noise.

## Real displays

- **NanoKVM PCIe (2026-12-27):** the picture was complete and upright, and the button worked, says the owner. For that the picture is turned round, unlike in `s10-display-and-key.md`: segments `A0`, lines `C0`. Then the pages 0 to 3 are visible. The other way it is upside down, and they are 4 to 7. This was measured with 0.1.0-rc.1 and options; the version with this as its default was not seen yet.
- **NanoKVM Cube:** nobody has seen a picture on its display yet.
