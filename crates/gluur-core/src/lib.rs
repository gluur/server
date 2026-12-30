//! What the roles of the Gluur server share: the messages between them and the traits a board implements.
//!
//! No network and no hardware in here. Everything that arrives from another role is checked before it is used, also when that role
//! is ours: a role that was taken over must not be able to do more than its messages allow.

pub mod board;
pub mod busy;
pub mod card;
pub mod clock;
pub mod handoff;
pub mod hostname;
pub mod input;
pub mod link;
pub mod mark;
pub mod media;
pub mod names;
pub mod net;
pub mod power;
#[doc(hidden)]
pub mod random;
pub mod screen;
pub mod sizes;
pub mod ssh;
pub mod steps;
pub mod stored;
pub mod system;
pub mod usb_drive;
pub mod usb_speed;
pub mod video;
pub mod wire;

/// Writes a line for the log. All roles share one output, and `eprintln!` writes a line in parts that can mix with those of others.
#[macro_export]
macro_rules! log {
    ($($what:tt)*) => {
        $crate::write_log(::std::format!($($what)*))
    };
}

#[doc(hidden)]
pub fn write_log(mut line: String) {
    line.push('\n');
    // Without a reader there is nobody to tell.
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
}
