//! Runs a program as on the kernel of the NanoKVM, which is built without some calls that all others have. The machines for our tests have a
//! normal kernel, so without this no test sees that we need one of them.

#![allow(unsafe_code)] // For the one call that sets the filter.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Those of CONFIG_ADVISE_SYSCALLS, CONFIG_AIO and CONFIG_BPF_SYSCALL.
const MISSING: &[libc::c_long] = &[
    libc::SYS_madvise,
    #[cfg(not(target_arch = "arm"))]
    libc::SYS_fadvise64,
    #[cfg(target_arch = "arm")]
    // SYS_arm_fadvise64_64, which `libc` does not have for musl.
    270,
    libc::SYS_process_madvise,
    libc::SYS_io_setup,
    libc::SYS_io_destroy,
    libc::SYS_io_submit,
    libc::SYS_io_cancel,
    libc::SYS_io_getevents,
    libc::SYS_bpf,
];

/// Only returns if it does not work. It needs root, and everything that the program starts has the same kernel.
pub fn run(program: &str, args: &[String]) -> io::Error {
    // `linux/filter.h` and `linux/seccomp.h`: load the number of the call, compare, and answer.
    let step = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
    let mut steps = vec![step(0x20, 0, 0, 0)];
    for call in MISSING {
        steps.push(step(0x15, 0, 1, *call as u32));
        steps.push(step(0x06, 0, 0, 0x0005_0000 | libc::ENOSYS as u32));
    }
    steps.push(step(0x06, 0, 0, 0x7fff_0000));
    let list = libc::sock_fprog {
        len: steps.len() as u16,
        filter: steps.as_mut_ptr(),
    };
    // SAFETY: the list and its steps live until the call returns, and the kernel copies them.
    if unsafe { libc::prctl(libc::PR_SET_SECCOMP, libc::SECCOMP_MODE_FILTER, &list) } != 0 {
        return io::Error::last_os_error();
    }
    let r = rustix::fs::fadvise(io::stdin(), 0, None, rustix::fs::Advice::DontNeed);
    if r != Err(rustix::io::Errno::NOSYS) {
        return io::Error::other("the calls are still there");
    }
    println!("ok    this kernel has no fadvise, as the one of the card");
    Command::new(program).args(args).exec()
}
