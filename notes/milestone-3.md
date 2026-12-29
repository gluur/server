# Milestone 3: keyboard, mouse, power and reset, in the simulation

Date: 2026-12-25. Everything here was tested with the simulated board only. No USB gadget and no power pin was touched, and neither has code
yet for a real board: `board-sg2002` still has no keyboard, mouse or power buttons.

**Since then** there is code for real boards: [host-control.md](host-control.md).

## Who controls the computer

- One page at a time has control. The first page gets it. Others watch, and can take it with a button; the old page is told.
- When the page with control goes, nobody has control until somebody takes it. A new page then gets it at once.
- A page that lost its connection gets control back, but only if nobody has it or the same login still has it.
- The web role ignores keys, mouse and presses from all other pages. When a login ends, its page can send nothing more.

## Letting go

Keys and mouse buttons are released when: control changes, the page with control closes, nothing confirms them for 3 s (the page repeats them
every second), the web role's link closes or has a bad message, the web role is silent for 5 s, or the input role starts or ends. The input role
does the last four itself, so they also hold when the web role hangs or was taken over.

**A key that is held is confirmed every 50 ms** since 2026-12-30, and the input role lets go of it 180 ms after the last word about it. A computer repeats a
key that is down for 250 ms or longer. When the message that it is up was late, because of the network or a busy processor, one touch became
`foxxxxxxx`. Ctrl, Shift, Alt and Win do not repeat, so they stay down for the 3 s above. After such a pause what waited comes at once, so a key that the
input role let go of counts again only when it was up, or was confirmed for another 150 ms. What programs and pasted text press is not confirmed, and
not cut short. On a PicoKVM with new viewers coming all the time, 132 letters: 10 too many before, none after.

Fixed on the way, all from milestone 1:

- A held key was forgotten when the mouse moved, and then stayed down after the page was gone.
- When the queue to the input role was full once, no input worked until that role was started again. Now what does not fit is lost, and all
  keys are released before anything else is sent.
- An input role that was killed left its keys down. The next one now lets go first.
- When the web role was replaced quickly, the video role could miss that and not tell the new one about the signal. Found by reading.

## Power and reset

| Press | Button is down | |
|---|---|---|
| short | 0.5 s | turns on, or asks the system to shut down |
| long | 6 s | cuts the power; ACPI asks for more than 4 s |
| reset | 0.5 s | restarts |

The input role times the presses and limits them: one at a time, 2 s between them, and at most 6 in a minute. What comes too early is refused
and not kept for later. The web role cannot change this. A press ends on time also when its page or the web role is gone. When the input role
ends in the middle, it lets go; when it is killed, the next process does that about a second later.

The page asks before each press, except to turn on a computer that is off. The web role logs which address asked.

## Tests

- 9 tests of the whole program in `crates/gluur/tests/control.rs`, 2 more of the input role alone in `roles.rs`, 1 more in the browser.
- 300 000 random messages for each kind that the roles exchange about input, and 150 pages of a logged-in browser that send random messages.
- The numbers are random but the same each time. A fuzzer that learns from the code (`cargo-fuzz`) is not set up.

## Not done

- USB reports and the choice between an absolute and a relative mouse (some BIOS menus need the second): after question 3.
- The lights of the keyboard (Caps Lock), the disk light, and wake-up.
- Long pasted text is sent as fast as it comes. In the simulation that works.
