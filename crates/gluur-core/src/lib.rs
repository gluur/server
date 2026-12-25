//! What the roles of the Gluur server share: the messages between them and the traits a board implements.
//!
//! No network and no hardware in here. Everything that arrives from another role is checked before it is used, also when that role
//! is ours: a role that was taken over must not be able to do more than its messages allow.

pub mod board;
pub mod handoff;
pub mod input;
pub mod link;
pub mod media;
pub mod power;
#[doc(hidden)]
pub mod random;
pub mod steps;
pub mod video;
pub mod wire;
