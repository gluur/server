//! Draws into a picture file: a small screen, and all letters of both fonts.

use tiny_screen::{Canvas, MEDIUM, Mono, SMALL, Style, draw};

fn main() -> std::io::Result<()> {
    let (small, medium) = (Style::new(&SMALL), Style::new(&MEDIUM));
    let mut all = Mono::new(200, 130);
    let area = all.area();
    draw::frame(&mut all, area, true);
    draw::centered(&mut all, 8, medium.times(2), "Hello", true);
    let mut y = 30;
    for style in [small, medium] {
        let mut x = 4;
        for letter in (' '..='~').filter(|c| style.height() > 5 || !c.is_ascii_lowercase()) {
            let letter = letter.to_string();
            if x + style.width(&letter) > area.width - 4 {
                x = 4;
                y += style.full_height() + 2;
            }
            x = draw::text(&mut all, x, y, style, &letter, true);
        }
        y += style.full_height() + 6;
    }
    std::fs::write("tiny-screen.png", all.to_png(4))?;
    println!("tiny-screen.png");
    Ok(())
}
