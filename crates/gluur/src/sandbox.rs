//! Rights that every role gives up before it does anything else.
//!
//! On the device each role will also get its own user, its own view of the files and a filter for system calls (milestone 2,
//! together with our system image).

use std::io;

use rustix::process::{DumpableBehavior, Resource, Rlimit};

pub fn enter() -> io::Result<()> {
    // Programs started from here can never get more rights than we have.
    rustix::thread::set_no_new_privs(true)?;
    // No memory dumps with keys in them, and other processes of the same user cannot look into this one.
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    rustix::process::setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )?;
    Ok(())
}
