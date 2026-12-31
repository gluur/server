# The screen on the device

The role `screen` (user 8106) shows the address, the state, and who is in control on a small display. It is there only if the board has a display. There are two kinds: tiny ones with one colour and a button, and touch screens with colours (JetKVM, PicoKVM). The pages of both are in `crates/gluur-screen`, and the drawing and the drivers in `crates/tiny-screen`.

## What it may do

- It opens one I2C bus and the button, and then gives up its rights. Of files it sees only those in `/proc` and `/sys` that it opened before, for the temperature, the processor, the memory and the network traffic. Its filter allows no more devices, connections or programs.
- It uses one address on that bus and never searches. The other addresses can belong to chips that must not be touched.
- The starting process tells it the name and address of the device. The web role tells it counts and states: whether the setup is done, whether there is a picture, how many people watch, and for how long somebody has control. It never gets names of users, passwords, tokens, or codes.
- The button only wakes the display and changes the page. It has no way to the attached computer.
- A touch screen can ask for a press of power or reset, only if an administrator has allowed that. See below.

## When it is on

Off means that the display itself is switched off. These turn it on for the chosen time:

- the start of the device, a press of the button, and "Turn it on now" in the page
- a new address, and somebody who takes control
- on the tiny displays, also news: a login, a new viewer, control that ends, a computer that goes on, off or to sleep, a picture that comes or goes, a lost network, and an update that failed

The tiny displays need the news because the button can be out of reach. On the NanoKVM Cube, PWR and RST are buttons of the attached computer, and the server does not see them.

News turns the display on at most 6 times an hour, and once a minute. Otherwise a computer that turns its picture on and off all the time would keep the display lit. What was not known for a moment is no news. The end of the setup is none either.

On a dark display, news shows the page that fits: `Free`, `2 live` or `IN USE` for people, the state for the computer and the picture, and the address for the rest. On a lit one it does not change the page, because somebody may be reading.

For an hour after an update failed, the first page says `UPDATE FAILED` instead of the picture. That is also so after a start, if the last update did not stay.

The first press on a dark display only wakes it. A press on a lit one goes to the next page.

The time is 1, 5, 15, or 60 minutes, or never. It is in the page for people who may change settings, and in `gluur.toml` as `[screen] off_after`. With "never", an OLED display wears out sooner and can burn in, although the picture moves.

The role keeps the time itself, with the monotonic clock, so a changed date does not matter. It needs neither the web nor the network role for the time and the button.

## Burn-in

The tiny displays are OLED. Each lit pixel becomes weaker with time, so a picture that stays leaves a dark shadow in lit areas.

- **Light on black:** the pages have light letters and thin lines on a black ground. No page has a large lit area, because it would wear the display, and on a worn display it is hard to read.
- **Movement:** every 2 minutes the picture moves by one pixel to the side, and every 6 minutes also up or down. It never loses a part. A page that fills the display has less room to move than one with a short text.
- **Counted from the start:** a press does not bring the picture back to the same place.

A test draws each page for 12 hours in all sizes: less than a third of the display is lit, and no pixel is lit for more than 80 % of the time.

This does not apply to the touch screens, which are LCDs.

## Touch screens with colours

The first page has the face: setup, ready, watched, in use, no network, or update. The next ones show the device itself (temperature, processor, memory), the network traffic, the picture from the computer, the storage, the computer, and what happened last. The last one is the power page, if that is allowed. The pages are for pictures with 240 lines and 240 or 280 columns. The glass with 280 columns has round corners, so text and bars stay further from the sides near the upper and lower edge. The ground is dark when nobody watches, and yellow when somebody does. The eyes are shut only if there is no picture from the computer. The eyes blink and look around only while the screen is bright.

A swipe to the left or a tap goes to the next page, a swipe to the right goes back, and a swipe down goes to the main screen, which is the face without another choice. The bar at the top shows how many pages there are and which one this is. The setup page has a QR code with only the address in it. It has no password or code, and the code is gone after the setup.

The screen becomes darker after a minute and turns off after the time in the settings. The touch that wakes it does nothing else.

`Touched` decides what is there and gives a small `Scene`. `paint` makes a picture only when the scene is a new one. The letters are outlines from Inter, in `crates/tiny-screen/fonts` with their licence. To see all pages as PNG files, run `GLUUR_PICTURES=FOLDER cargo test -p gluur-screen`.

### Power and reset

- The power page is off after the installation. A person who may change settings turns it on in the page, or with `[screen] power_buttons = true` in `gluur.toml`. Then anybody at the device can use it without logging in.
- A finger must stay on the button for 2 s. When it then lets go of power, that is a short press. After 8 s in all it is a long one, which forces the computer off. Reset happens after 2 s.
- A finger that leaves the button or lets go earlier does nothing. The same is true when the touch screen says that it has lost events, when the setting is turned off, or when the page changes.
- The role reads all touches before it looks at the time. So a process that was asleep never takes a finger that is gone for one that stays.
- The web role decides. It checks the setting again and refuses a wish that is older than 1.5 s. The log says "somebody at the device".

## Rotation

An administrator can turn the picture by 90, 180 or 270 degrees in the page. This is for all displays, and touches turn with it. It is not on the device itself, and it is kept in the file `screen-turn` in the state folder.

- On a tiny display that stands on its short side, one page shows everything: the face, the address and the state, one below the other. If it is only 32 pixels wide, it shows the address with one number on each line.
- On a display with 240x280 pixels, the pages with 240 lines are in the middle.

## Main screen

An administrator can choose in the page which screen comes first. It is there after the start, when somebody wakes the display, and after a swipe down. It is kept in the file `screen-main` in the state folder. A new address, somebody who takes control, and an update still show their own page. A touch screen goes back to the main one when it becomes darker and nobody has control.

## Live picture

The page `Picture` of a touch screen can show what the attached computer shows, at most ten times a second, and less often if that would take more than a tenth of the processor. An administrator has to allow that first, because anybody at the device can see it then. It is kept in the file `screen-live` in the state folder.

The screen role asks for it only while that page is to be seen, and the web role passes that on only if it is allowed. The video role then makes a small copy of a captured picture. On the RV1106 the scaler of the chip does that (RGA); without one the processor takes two values for each dot. The web role gives the copy to the screen role. If nobody watches in a browser, capture and encoder run only for as long as the page is open.

## The name

The display shows a name only if the system says that it announces it. The host name is not enough: on our own system it is made for each device, such as `gluur-1a2b`, while the network knows the device as `gluur.local`, or as `gluur-2.local` if there is another one.

The system writes the name into a file and gives the server its path with `--name-file FILE`:

- It holds one line with the complete name, such as `gluur.local`. Letters, digits, `-` and `.` are allowed, 70 characters at most.
- It may appear, change and disappear at any time. The server reads it every 2 s. Write a new file next to it and rename that, so that the server never sees half a name.
- Remove it, or leave it empty, while nothing is announced.

Without the option, without the file, or with something else in it, the display shows only the address. With only an IPv6 address and no name, it says `IPV6 ONLY`.

The certificate of the device follows this name, see [hostname.md](hostname.md).

## When something is wrong

Nobody waits for the display. The messages to the role are dropped if it does not read them. If the display does not answer, the role tries again after 10 s, then less and less often up to 5 minutes, and at each press of the button. The page says that the display does not work.

A driver that hangs can hold the process in the kernel, where nothing can end it. The server then leaves it behind when it stops, and does not wait.

## Tests

`--board sim-touch` has a simulated touch screen with 280x240 pixels, or with `--screen-size 240x240`. The picture is `sim-display.png` in the folder of the simulator. Write lines to `sim-touch` there: `120 200` for a finger at that place, `up`, or `lost`. The tests are in `crates/gluur/tests/touch.rs`.

`tools/arm/vm-arm.sh glass` runs the real program on 32-bit ARM with the kernel `soc/rv1106` of `gluur/gluur`, with a framebuffer that the kernel has for tests, a touch panel made by uinput and a plain folder for the backlight. It does not test the panel, its wiring or its driver.

`gluur test-screen SECONDS --board jetkvm` shows colours and a frame, follows the finger, and says how much of the processor a picture takes.

`tools/test-screen.sh` runs the real program in a virtual machine, with a display made by CUSE and a key made by uinput (`gluur-peep glass`). It also makes the display vanish and hang.

`gluur test-screen SECONDS` is for a person in front of the device. No other program may use the display then. A display with 64x32 pixels shows only half of the memory of its chip. The test draws a frame and a large sign, `F0` or `F4`, into one half after the other, while the other half stays dark. If only the second sign is visible, use its number with `--screen-first-page`.

The whole memory is cleared before the display goes on, so a wrong setting shows nothing instead of noise.

## Real displays

- **NanoKVM PCIe (2026-12-27):** the picture was complete and upright, and the button worked. For that the picture is turned round: segments `A0`, lines `C0`. Then the pages 0 to 3 are visible. The other way it is upside down, and they are 4 to 7. This is the default since then, and the display works with the image of 0.1.0-rc.6.
- **JetKVM and PicoKVM:** the screen works on a PicoKVM (2026-12-29): upright, the right colours, and touching and swiping work. On a JetKVM (2026-12-31) the picture is upright, and swiping works. JetKVM's own software uses 300 lines, but the first 20 are not on the glass. These facts are from their own software:

  | | JetKVM | PicoKVM |
  |---|---|---|
  | Panel | ST7789V, 240 x 280 with round corners. The memory has 20 lines before them | ST7789V, 240 x 240 |
  | Turned by | 270 degrees | 180 degrees |
  | Touch | at 0x15 on I2C 3 | CST816S at 0x15 on I2C 4 |
  | Source | `jetkvm/rv1106-system`, `jetkvm/kvm` | device tree and kernel in Luckfox's system 0.1.10, `LuckfoxTECH/kvm` |

  The server takes the size from `/dev/fb0`, and turns a square picture by 180 degrees and another one by 270. `--screen-upside-down on` adds half a turn. The direction of the touch panel is that of the glass; for the JetKVM that is assumed.
- **NanoKVM Cube (2026-12-29):** the picture was upright with the settings that the server has for it, 128x64 pixels at address `0x3d`. The buttons PWR and RST changed nothing that Linux can read. Nobody has pressed the key `gpio-keys` 431 on one yet.
