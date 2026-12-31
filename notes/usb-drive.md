# The SD card as a USB drive

On a device whose boot loader and card can do it, the system says so in `/run/gluur-usb-drive`, or the file of `--usb-drive-file`: one line `minutes N`, after so many minutes an unused drive
closes. N is 0, 1, 5, 15 or 60, and 0 means never. Without that line, or without the file, the page shows nothing about the drive.

**Settings**, **Device** has the choice of that time and the button **Open the card as a USB drive**, both only for administrators. The button asks for the password again. The device restarts, and
the page is away until the drive is ejected or closes. The computer at the USB port can read and change everything on the card, settings included, and so take over the device. Opening the drive erases nothing.

The server writes into the folder of `--system-settings`, mode 0600, and runs the program of `--system-changed`, as for `ssh.md`:

- `usb-drive-minutes`: the number and a line end. The system stores it and writes `/run/gluur-usb-drive` anew.
- `usb-drive-now`: the line `open`. The system removes it first. It does nothing while an update is written or on trial, and the server does not ask then.

## Tests

`gluur-core/src/usb_drive.rs`, `crates/gluur/tests/usb_drive.rs` and the page in a browser. What the system does is not tested here.
