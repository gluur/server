# USB test of the Cube with a Raspberry Pi 4 as the computer

Folder `card-hands-2`. The parts:

| File | Where |
|---|---|
| `cube/gluur`, `cube/gluur-watch`, `cube/card-hands.sh` | the Cube, together in one folder on its ext4 partition (not `/data`, which is exFAT). At least 100 MB free |
| `pi/gluur-watch` | the Pi (64 bits, static) |

**Never on the PCIe card.** The script refuses every step with USB there (`/etc/kvm/hw` is `pcie`) unless `USB_ON_CARD=free` is set. Do not set it.

## Before: on the Cube

1. Stop the server that runs now, and whatever starts it again. It has the keyboard and mice of `g0` open (`/dev/hidg*`), the video hardware and port 8443. If it, or
   anything else, serves a watchdog, that must go on: our server does not serve one. `sh card-hands.sh look` changes nothing and shows which processes still have
   `/dev/hidg*`, `/dev/cvi*` or `/dev/watchdog*` open.
2. **`g0` must be removed; to disconnect it is not enough.** The kernel allows 4 HID functions in total, connected or not. `g0` keeps 3, and we need 3. In a virtual
   machine our server then refused, with that reason. At least: disconnect it (empty `UDC`), then unlink and remove its `hid.*` functions. The rest may stay
   if it is not connected, but removing all of `g0` is clearer.
3. Do it in this order: first the server that has `/dev/hidg*` open, then `UDC`, then the functions. Removing a HID function while somebody has its file open can crash kernels
   as old as this one, as far as I know; not tested here.

If `/data` was shown to the computer by `g0`, it is gone from the Pi after this. Check first that the Pi has not mounted it.

The server leaves the video hardware alone (`--video off`), so the page shows no picture. It gets no lines for the buttons either: without `BUTTONS=free` nothing reads or
writes them. Do not set that.

## Steps

On the Cube, as root, in the folder:

    export BOARD=nanokvm-cube USB_ID=1209:0001

| | On the Cube | On the Pi, as root | Tests of s8, section 8 |
|---|---|---|---|
| 1 | `sh card-hands.sh look` | | reads only |
| 2 | `sh card-hands.sh image` | | 7: the kernel takes an image from the drive role |
| 3 | `sh card-hands.sh serve` | `./gluur-watch look 1209:0001` | the Pi sees the device: 3 input devices and 2 drives |
| 4 | goes on | `./gluur-watch <cube>:8443 <code> attached 1209:0001 keys,drive` | 3, 10, 11 |
| 5 | stop it with Ctrl-C, `serve` again | `./gluur-watch <cube>:8443 <new code> attached 1209:0001 cable` | 12, without pulling the cable |
| 6 | `PACE=10 sh card-hands.sh serve`, then with 5, 2 and 0 | each time: `... attached 1209:0001 letters` | 6: is any of 2000 letters lost? |
| 7 | `SECONDS_LONG=120 sh card-hands.sh writes` | restart the Pi, if that is allowed | 4: what the kernel answers. Only reports with nothing pressed |
| 8 | `sh card-hands.sh end` | | takes our device away |

- `serve` prints the code and runs for 30 minutes. It makes a new code and a new USB device each time, so start it before the program on the Pi, and start it again for each
  `attached`. Ctrl-C ends it properly.
- Then restart the Cube to get `g0` and the usual server back.
- Please send `hands-steps.txt` and `hands-server.log` of the Cube, and what the program on the Pi printed.
- **Do not use the step `letters` of the script here.** It types Enter too, into whatever has the keyboard on the Pi. It refuses without `TEXT_FIELD=open`.
- With `PACE=0`, `attached ... letters` may well say FAIL. That is the answer that we want, not a mistake.

## What the program does on the Pi

These are the only commands that run on the Pi:

    sudo ./gluur-watch look 1209:0001
    sudo ./gluur-watch <cube>:8443 <code> attached 1209:0001 <parts>

- **`attached` and `look` start no other program**, no `/bin/sh` either. The commands of the shell in `hands.rs` belong to the test in the virtual machine (`hands`), where
  the device is its own computer. Do not use `hands`, `writes` or `drive` on the Pi.
- It finds the one USB device with these numbers whose maker is `Gluur`. If there is none or more than one, it stops. Input devices and drives are only
  those that the kernel lists below that USB device. Each file in `/dev` is checked after opening: it must have the number that the kernel gives for our device.
- **Input:** it takes all three (EVIOCGRAB) before it even logs in on the Cube. If one is missing or another program has it, it stops with "Nothing was typed". While it has them,
  neither the console nor another program hears them. If they are gone in the middle, it stops typing. At its end it first closes the connection, waits until
  nothing has come for 2 s, and only then lets go.
- **What is typed** is letters, digits and spaces, and one left click. Never Enter, and no Ctrl or Alt. After Ctrl-C or `kill` it cannot wait; a few letters could then reach the console.
- **Before it has taken them** the Pi hears a new keyboard and two mice, reports with nothing pressed, and one movement of the pointer to the middle of the screen.
- **Drives:** it opens only ours, only for reading, and mounts nothing. Our drives are read-only for the Pi anyway. The images are 3 MB of numbers without a file system.
  It ejects our CD once in a while, and at the end both drives are empty.
- **Only `cable` changes something on the Pi:** it writes 0 and then 1 to the file `authorized` of our USB device, so that the Pi lets go of it and takes it back. Also after a
  mistake of the program it writes the 1. After `kill -9` in between, the device stays off until it is connected again; step `end` or a restart of the Cube does that.
- It writes no file, installs nothing, and leaves nothing mounted. The Pi's own services may do what they do with each new disk and keyboard (lines in the log of
  the kernel, perhaps a message on a desktop).

A desktop or a service on the Pi that looks at the new CD can lock the drive for a moment, and `udev` may lock a CD that is in the drive. So the program tries to eject for up to 20 s. If the
page cannot eject a CD, but the Pi can, that is worth knowing.

## What was tested, and what not

- In the virtual machine (RISC-V, Linux 6.12, simulated USB port): `keys,letters,drive,cable` passed; meanwhile another program listened to the same input devices and heard
  nothing; a second `attached` was refused; other numbers were refused; `g0` as described; without `BUTTONS=free` the lines kept their level; on type `pcie` no USB device.
- With a made-up `/sys`: other keyboards, disks, a device of `Gluur` with another number, two with the same numbers.
- The program for the Pi ran in an emulator (`qemu-aarch64`): login, upload and video from a simulated board, and the search for the device, which was not there.
- **Not tested:** the program for the Pi with a real input device or drive, the kernel of the Pi, its other programs, and our USB device on the real controller.

## Results, and what changed afterwards (2026-12-25)

This ran on the Cube with a Pi as the computer. Input devices and drives were found; all keys arrived; none of 2000 letters was lost with 5, 2 and 0 ms. There were no kernel errors.

- **Linux locks each CD that is inserted** (`udev`), so "locked" is normal there. The test unlocks the drive before it ejects, and a positive result of the kernel now counts as a refusal.
  Before, it passed for success.
- **`cable` is gone from `attached`.** Writing 0 to `authorized` on the Pi changes nothing on the side of the Cube. The simulated USB port does notice it, so the test in the virtual
  machine keeps it. A pulled cable still has to be tested by hand.
- **The page** says that Linux locks every CD, and to eject it on the computer. If the kernel of the device has `forced_eject` (in Linux since 2022; the stock kernel is older), it also offers to
  force it, and asks before.
- **The normal pace is 5 ms** now. `--key-pace` stays. A BIOS was not tested.
