# tiny-screen

Draws text and simple shapes on tiny displays with one bit per pixel, such as the OLED modules with an SSD1306 or SH1106 controller. It uses nothing but the standard library, and `libc` for I2C on Linux.

```rust
use tiny_screen::{Canvas, Controller, Display, MEDIUM, Mono, Paged, Panel, Style, Wire, draw};

# fn main() -> std::io::Result<()> {
// On Linux: `tiny_screen::I2c::open("/dev/i2c-1", 0x3c)?`. This one only records the bytes.
let connection = Wire::default();
let panel = Panel::new(Controller::Ssd1306, 128, 64).expect("a known size");
let mut display = Paged::new(connection, panel)?;

let mut picture = Mono::new(128, 64);
let area = picture.area();
draw::frame(&mut picture, area, true);
draw::centered(&mut picture, 25, Style::new(&MEDIUM).times(2), "Hello", true);

display.power(true)?;
display.show(&picture)?;
# Ok(())
# }
```

## Parts

| Part | What it does |
| --- | --- |
| `Display` | A display: show a picture, turn it on and off, and set the contrast |
| `Paged` | The driver for the SSD1306 and SH1106. It sends only what changed since the last picture |
| `Connection` | How bytes come to a controller. `I2c` uses the `i2c-dev` driver of Linux, and `Wire` records them for tests |
| `Memory` | A display without hardware, for tests and simulators |
| `Canvas` | Something to draw on. `Mono` is one, with one bit per pixel, and can write itself as a PNG file |
| `draw` | Lines, frames, ellipses, small pictures, and text |
| `SMALL`, `MEDIUM` | Two fonts with capital letters of 5 and 7 pixels. `SMALL` has no small letters. Both were drawn for this crate |

The drivers follow the public data sheets of the controllers.

## Good to know

- **OLED displays burn in.** Pixels that are often lit become darker over the months. Call `Display::power(false)` when nobody looks. That switches the display off, and it keeps its picture.
- After an error, call `show` again later. The driver then sets up the display from the beginning, because it may have been without power.
- `Panel::new` knows the usual wiring of common sizes. If the picture is shifted, mirrored, or has gaps between the lines, change the fields of `Panel`.
- An answer on the bus does not mean that somebody can see the picture.

## Not supported yet

SPI, other controllers, and pictures with grey levels or colours. `Canvas` and `Display` leave the kind of picture open, so these can be added without changes to programs that use them.

## Example

This writes the picture above, and all letters of both fonts, into `tiny-screen.png`:

```sh
cargo run -p tiny-screen --example picture
```

## Credits and licence

The design follows [BeatGlow/display](https://github.com/BeatGlow/display), a Go package: one interface for all displays, with connections, pictures, and drawing apart from the drivers. No code was taken from it. The licence is BSD-3-Clause.
