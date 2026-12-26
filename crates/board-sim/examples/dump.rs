//! Writes a few seconds of the simulated screen as an H.264 file, to check it with another decoder.

use std::io::Write;
use std::time::Duration;

use std::time::Instant;

use gluur_core::board::{InputSink, VideoSource};
use gluur_core::input::ToInput;
use gluur_core::video::Rate;

fn main() -> std::io::Result<()> {
    let out = std::env::args().nth(1).expect("a file name");
    let dir = std::env::temp_dir();
    let rate = Rate {
        group: u32::MAX,
        ..Rate::new(30, 3000)
    };
    let mut video = board_sim::video(&dir, rate, None)?;
    let mut input = board_sim::input(&dir)?;
    let mut file = std::fs::File::create(out)?;
    let mut sizes = (0, 0, 0);
    for i in 0..60u16 {
        input.send(
            &ToInput::Keyboard {
                modifiers: 0,
                keys: [
                    if i % 2 == 0 {
                        4 + (i / 2) as u8 % 26
                    } else {
                        0
                    },
                    0,
                    0,
                    0,
                    0,
                    0,
                ],
            },
            Instant::now(),
        )?;
        input.send(
            &ToInput::Mouse {
                buttons: 0,
                x: i * 500,
                y: i * 400,
                wheel: 0,
            },
            Instant::now(),
        )?;
        if let Some(p) = video.next_picture(i == 0 || i == 30, Duration::from_secs(1))? {
            file.write_all(&p.data)?;
            if p.complete {
                sizes.0 = p.data.len()
            } else {
                sizes.1 += p.data.len();
                sizes.2 += 1
            }
        }
    }
    println!(
        "complete picture {} bytes, others {} bytes on average",
        sizes.0,
        sizes.1 / sizes.2
    );
    Ok(())
}
