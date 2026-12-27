//! A simulated card with two systems, for tests that are scripts. See `board_sim::systems`.

use std::io;
use std::path::Path;

use board_sim::systems::{boot, image, kernel, make};

/// `args` is what follows `card` on the command line.
pub fn run(args: &[&str]) -> io::Result<()> {
    match args {
        ["make", folder, version, program] => {
            std::fs::create_dir_all(folder)?;
            make(Path::new(folder), version, &std::fs::read(program)?)
        }
        ["start", folder] => {
            let s = boot(Path::new(folder))?;
            println!(
                "the boot loader starts {}: {}",
                s.running.name(),
                s.how.name()
            );
            Ok(())
        }
        ["parts", version, program, to_kernel, to_system] => {
            std::fs::write(to_kernel, kernel())?;
            std::fs::write(to_system, image(version, &std::fs::read(program)?))
        }
        _ => Err(io::Error::other("see the help")),
    }
}
