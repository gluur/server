# USB device, virtual drive and power buttons on real boards

**Since then** keyboard, mouse and drive work on a NanoKVM, also with a Mac, and so does the reset button of the page. The power button was not tried on a computer yet. The rest of this page is from the day before that.

Date: 2026-12-25. **No device was touched.** The program for the card ran in a virtual machine; what was real there and
what was not is at the end.

## Options

| Option | Without it |
|---|---|
| `--usb-id 1234:abcd` | the USB device has the numbers that are built in. With `none` there is no USB device, so the computer sees no keyboard, mouse and drive. Everything else works |
| `--images <folder>` | images are in `<state>/web/images`. The folder must be empty or ours, and its file system must know users, so not exFAT |
| `--key-pace <ms>` | 5 ms from one keyboard report to the next. On the Cube, Linux lost none of 2000 letters with 5, 2 and 0 ms; a BIOS was not tested |
| `--video off` | the video hardware is used. With `off` it is left alone, for tests of the other parts |
| `--large-cd on` | images from 2,359,296,000 bytes on cannot be a CD, as the stock kernel needs it. With our kernel this can be `on` |

## Buttons and light

- The type in `/etc/kvm/hw` must fit `--board`: `beta` for the Cube, `pcie` for the card. With `alpha`, an unknown type or no file nothing is
  touched, and the page has no "Power" button. The same when a line is not set up. We never set one up.
- Both buttons are let go when the server starts, and never down together.
- A line stays as it is when its process ends. So the starting process watches the input role: it lets go of both when the link to that role
  closes, and when a button is down for more than 7.5 s; then it also ends the role. When the starting process itself is killed, the input role ends
  and lets go.
- **A role that hangs at the end** is killed after 20 seconds by the outermost process, or after 22 by the starting process if the outermost one is gone. The next
  input role releases everything before it does anything else. While the server runs, nobody notices an input role that hangs; it never waits for a driver.
- **What is left:** if both are killed in the same moment, or the card restarts in the middle of a press, the button stays down until the server
  starts again. Only the hardware or the kernel could prevent that. Step `restart` shows how bad it is.
- The light says on or off after 3 s without a change, and "blinking" after two changes in less. The page then says that the computer probably sleeps.
- A dark light can also be one that nobody connected. So "off" is only said when the light was on for 3 s at some time since the server or the input role started; until then it is "unknown".
- While the computer sends a picture or uses our keyboard, the page, MCP and the display say "unknown" instead of "off" or "blinking". Whoever believes a wrong "off" presses the button and shuts the computer down.

## USB device

- The starting process defines it through configfs: keyboard, relative mouse, absolute mouse and mass storage with two drives, 4 of 6 buffers. It refuses
  when another USB device is bound, so **the start script of the image must not define one too**.
- If our device is there already with the same settings, it stays. A computer that installs from the drive does not notice that the server
  started again. It also stays when the server ends.
- The input role never waits for the computer. A report that cannot be sent for 50 ms is thrown away, everything is released first when it works again, and
  after each new connection each part gets a report with nothing pressed.
- **Other than the spec:** a text that is being typed may wait for 1 s instead of 50 ms, because the virtual machine showed that a short pause otherwise
  cuts off a pasted text. If it takes longer, the whole rest is thrown away, not only a part. The 50 ms were a choice.
- Mouse movement is joined, clicks never. "Capture mouse" in the "Keys" menu uses the relative mouse.
- Only a pressed key wakes a sleeping computer, at most once per second, and the key itself does not arrive.
- The page says when the computer sleeps or is not connected.
- **Connected and quiet:** a BIOS sets the keyboard up and then reads no key for some seconds. Keys in that time are lost. When a key could not be sent for
  300 ms, the page says so until the computer takes a report again. Before the first key nobody can know it.

### Speed

Settings > Device has the choice, for everybody with the permission `settings`. It says which speed is in use too, from `current_speed` of the USB controller.

| Choice | `max_speed` of the device | `auto_speed` of the controller |
|---|---|---|
| Automatic: slow at first, fast when the operating system asks for it | `super-speed-plus`, which the kernel has by itself | 1 |
| Fast | the same | 0 |
| Compatible: always slow, for a computer that beeps or loses the keyboard | `full-speed` | stays as it is |

- `auto_speed` is `/sys/bus/platform/devices/4340000.usb/auto_speed`, which only the kernel for the NanoKVM boards has. Without it there is no "Automatic". Without a choice it is
  "Automatic" where that exists, and otherwise "Fast". A kernel without `max_speed` has no choice, and the page shows nothing about it.
- The choice is the file `usb-speed` in the state folder. An older state folder does not have it, and that is as if nobody chose anything.
- For a change, the starting process ends the input role, which lets go of all keys and buttons. Then it disconnects the device, writes both files, connects it, and starts the input
  role again: the files of the old keyboard and mice do not work any more. The image stays in the drive, but the computer sees it go and come back. The page says so before.
- If that fails, the device gets the speed from before. If the input role does not end within 3 s, it is killed.
- Tested with normal files in `crates/gluur/tests/usb_speed.rs`, and with a kernel without `auto_speed` in `tools/test-hands.sh`. On a NanoKVM, "Automatic" worked in a BIOS and in Linux: the computer connects at 12 Mbit/s and gets 480 when Linux asks. If the fast connection does not come up, the
  controller stays slow for a while. The choice in the page was not tried on a device yet.
- The simulated board has the same files in `sim/usb` in its state folder.

## Virtual drive

- A new role `drive` (user 8104) changes the image, because that can wait for the computer and the input role may not. It sees only its own processes
  and the setting `file` of the two drives, not `ro`: it cannot make a drive writable.
- It gets an open file and gives the kernel `/proc/self/fd/<n>`. Images have mode 0640 and the group of this role.
- **Two drives, one for CDs and one for disks, of which at most one is full.** The spec has one and switches `cdrom`. But a computer asks only
  once, when it finds a drive, whether that is for CDs (SPC, INQUIRY), so with one drive a change from disk to CD would need a new connection. The price:
  the computer always sees an empty second drive, and a BIOS that knows only the first drive of a device cannot start from the disk. Test 8 must show that.
- For an `.iso` the page offers "As CD" and "As disk". The CD is not offered above the limit.
- A drive that the computer has locked keeps its image, and the page says so. We never disconnect USB to force it.
- What the computer ejects itself is noticed within a second.

## Paste a text

"Paste text", in the panel "Keys" of the page, sends a text of up to 10,000 characters to the server, which types it with the code and the pace of `type_text` for programs (`gluur-web/src/typing.rs`).

- The person chooses the keyboard layout of the computer: US, UK, German, French, Spanish or Belgian. The browser remembers it, and the on-screen keyboard has the letters of the same layout. The table is `page/layouts.js`, for page and
  server. `tools/check-layouts.py` compares it with the Windows layouts in Unicode's CLDR and the Linux ones in xkeyboard-config: every entry is the same in both. In French and
  Spanish `~` waits for the next key on Windows and not on Linux, so these have a choice for each. No layout was compared with macOS or tried on a real computer.
- Some letters need two keys, such as `^` and `e`. When it stops between these two, the computer still waits for the second one, and the next key that somebody presses
  can get the accent.
- The page shows each character without a key, and types nothing until the person has removed them. The server checks it again and ends the
  connection when a page sends such a text.
- The server does not see the layout of the computer, so the page says what must be set. With another layout other characters appear, and nobody hears of it.
- Caps Lock is switched off before a text and on again afterwards, also after "Stop", a key of the person, or when the page goes. Another Shift for each letter would not do:
  what Caps Lock does depends on the layout. The text waits up to a second until the computer says that it is off. When it does not say so, nothing is typed.
  When Caps Lock goes on in the middle, for example at the keyboard of the computer itself, the text ends.
- The computer says what is on through the lights of the keyboard: a report of one byte, which it sends when something changes. Until the first one, after a new connection
  and after a new start of the server, nobody knows it. Then the text is typed, and the page says that Caps Lock must be off. A computer that sends the lights over the control
  endpoint (`SET_REPORT`) is refused by the kernel, because our keyboard has an endpoint for them, so there it stays unknown.
- It stops with "Stop", with a key of the person, when the panel or the page closes, when the connection, the login or control is gone, and when the computer or the input role
  no longer listens. Then everything is released, and what waits for the computer is thrown away. The number of characters that the page shows can be 4 too low.
- A computer that sleeps loses the first keys, so the text would have a hole. A Shift key wakes it first. When that takes more than a second, nothing is typed: then
  the whole computer was asleep, and nobody knows what is on its screen now.
- The text is only in the field and in the memory of the server while it types. It is not stored. The log says that somebody typed a pasted text, without the text or its length.

## Keyboard on the screen

The panel "Keys" can show a keyboard over the picture (`page/board.js`), for keys that the own one does not have. It is only in the page: the server gets the same key reports.

- It sends which key is pressed. The letters on the keys are those of the chosen layout, and the computer decides which character comes.
- Ctrl, Shift, Alt, AltGr and Win really go down on the computer, until the next key or mouse button goes up. A second press lets go of them, so Win twice opens the start menu.
- It is dragged by its title or moved with the arrow keys, always stays over the picture, and jumps to an edge that is nearer than 28 pixels. The browser keeps the place. It
  is stored as a part of the free room, so at an edge it stays there when the window changes.
- On a narrow screen it has two sides, because all keys at once would be too small for a finger.

## Found by these tests

- **The web role lost keys of a long text.** It had room for 256 messages that wait for the input role; now 16,384. The simulation never showed this. There is a test now.
- **A text could arrive with a hole in it.** That needs an input role that hangs, or is so slow that 16,384 messages wait for it. What did not fit was
  dropped and all keys were released, but the rest of the same text was typed when there was room again, and the page heard nothing. Now no key and no
  power press counts until everything is released, half of the room is free and the keys were quiet for half a second. The page says so meanwhile, and a program that
  uses MCP gets an error. A key release was never lost for good: the release of all keys goes before anything else, also when the role is replaced.
- **A new input role could get what was meant for the old one.** Keys and mouse can wait in the connection of the page while the role is replaced, on a busy device or a slow
  network. Then the end of a text was typed without its middle, or a mouse button went down. Now each role has a number, and the page answers with it. Until then nothing from
  the page counts, and the page shows that keyboard and mouse do not work. A program that types gets an error and has to look before it goes on.
  A page that is still open after an update loads itself again when it hears of another version. One from before this change cannot do that, and does not answer. The server
  ends its connection after 10 seconds, the page connects again, and works.
- With our kernel a write can be refused while the state already says `configured`, during the setup of the device. That now counts as "not connected".
- Lines of different roles could mix in the log. Each is now written at once.

## Tests, and what was real

| Where | Real | Not real |
|---|---|---|
| `tools/test-hands.sh`, a virtual machine with the program for the card | configfs, HID and mass storage of Linux, its USB host side, keyboard, mouse and disk drivers; lines in sysfs that keep their level, under the name and number of a card; users, own folders and filters | the USB controller (`dummy_hcd`: the machine is plugged into itself); the lines lead nowhere; the folders `chip0` and `chip7` with their labels, which Linux has since 6.17; the light is a line that the test sets; a newer kernel (6.12) without `wakeup_on_write`; "cable out" means that the computer lets go of the device |
| 14 unit tests in `gluur-usb` | nothing | the computer and time are simulated: pauses, sleep, waking, both kinds of errors |
| 5 unit tests in `board-sg2002`, 1 of the light in `gluur-core` | nothing | ordinary files instead of lines |
| the simulated board and the browser | the page | everything else |

In the virtual machine: 600 letters complete and in order, both mice, keys released after a killed role and after a new connection, both kinds of drive with the
same bytes, no writing, a locked drive, ejecting by both sides, an image with mode 0600 refused, a button that comes up after `kill -9` within 25 ms
and after a role that hangs in less than 8 s, `alpha`, a missing line, no numbers, and another USB device.

**Not tested anywhere:** a sleeping computer with a real kernel, waking, a real cable, the controller of the chip and its buffers, a BIOS, UEFI, any start from the drive,
the levels of the real lines, and images above the CD limit.

`tools/card-hands.sh` has the steps for section 8 of the spec. All of them except `light` and `restart` ran in the virtual machine.

Later: with a Raspberry Pi as the computer, see [card-hands-2.md](card-hands-2.md). The kernel allows 4 HID functions in total, so another USB device with more than one
keeps ours away even when it is not connected; the server says so.

Browsers report the mouse also when it lies still, up to 60 times per second while it is captured. The page sent each of those as a movement by 0, so the computer
could never go to sleep. Now only a new place, a button or the wheel is sent (2026-12-25).

## Keeping the screen of the computer on

A switch in the settings, page Device, off after the installation (`crates/gluur-web/src/wiggle.rs`). When nobody has used keyboard or mouse for 30 seconds, also when no
page is open, the relative mouse goes one step to the right, and 30 seconds later one to the left. Both at once would
let the pointer wander on a Raspberry Pi: it asks so seldom that the second step is too old by then, and is dropped (seen on 2026-12-30). The lock screen of Windows turns the display off after a minute, so 30 seconds is short enough. A
computer that sleeps is left alone, and so is a key or button that is down. The text console of Linux only counts keys, so its screen still turns off.

## Why the absolute mouse calls itself a mouse

The kernel of Raspberry Pi asks a fast USB mouse only every 1 to 4 seconds, unless it starts with `usbhid.mousepoll=0`. It would not do that to a "pointer" (usage 1 instead
of 2). But macOS takes a pointer for an analog stick, and does not put the mouse where we say. QEMU had that problem and changed its tablet to "mouse" (commit 0cd089e937f2).
So it stays a mouse.
