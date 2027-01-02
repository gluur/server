# Source this on the build machine. Everything lives in one folder, `nk` in the home folder or the one in $NK. Only Rust may also come from
# /opt/rust, when the machine has one for all its users.
export NK=${NK:-$HOME/nk}
# The lock of the build machine comes with an open file. A process that a test leaves behind must not hold it.
exec 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&-
export RUSTUP_HOME=$NK/rustup CARGO_HOME=$NK/cargo CARGO_TARGET_DIR=$NK/server-target
export PATH=$CARGO_HOME/bin:$PATH
# Only the administrator can add to the shared Rust. Downloaded crates and cargo-deny stay in our own folder.
if [ -x /opt/rust/cargo/bin/cargo ]; then
    export RUSTUP_HOME=/opt/rust/rustup PATH=/opt/rust/cargo/bin:$PATH
fi
# All copies of this repository share that folder. Cargo knows a file by its place in the workspace and by its time, so it takes what another copy
# built for ours when that is newer. So for each job all our files are new.
if [ -z "${GLUUR_FRESH:-}" ] && [ -d crates ]; then
    find crates tools page Cargo.toml -type f -exec touch {} +
    export GLUUR_FRESH=1
fi
# Debian's riscv64 cross gcc, unpacked by tools/setup-build-machine.sh. Used only for the C parts of `ring`.
X=$NK/cross-riscv64/root/usr
A=$NK/cross-aarch64/root/usr
export LD_LIBRARY_PATH=$X/lib/x86_64-linux-gnu:$A/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}
export CC_riscv64gc_unknown_linux_musl=$X/bin/riscv64-linux-gnu-gcc
export AR_riscv64gc_unknown_linux_musl=$X/bin/riscv64-linux-gnu-ar
export CFLAGS_riscv64gc_unknown_linux_musl="-march=rv64gc -mabi=lp64d -isystem $X/riscv64-linux-gnu/include -U_FORTIFY_SOURCE -fno-stack-protector"
# Puts the page together, see crates/gluur-web/build.rs.
export GLUUR_ESBUILD=${GLUUR_ESBUILD:-$NK/esbuild/root/usr/bin/esbuild}
# The same for a Raspberry Pi with 64 bits. The musl that comes with Rust has no helpers for "outline atomics".
export CC_aarch64_unknown_linux_musl=$A/bin/aarch64-linux-gnu-gcc
export AR_aarch64_unknown_linux_musl=$A/bin/aarch64-linux-gnu-ar
export CFLAGS_aarch64_unknown_linux_musl="-isystem $A/aarch64-linux-gnu/include -U_FORTIFY_SOURCE -fno-stack-protector -mno-outline-atomics"
# Files that were compiled before come from the cache of the build machine, sccache, if it is there. GLUUR_NO_SCCACHE=1: without it, for
# example to see whether two builds give the same files.
if [ -r "$NK/sccache/env.sh" ]; then
    . "$NK/sccache/env.sh"
    [ -z "$GLUUR_SCCACHE" ] || export RUSTC_WRAPPER=$GLUUR_SCCACHE
fi
# The data for faster repeated builds takes many gigabytes, and the disk of the build machine is small.
export CARGO_INCREMENTAL=0
# The whole debug information of all tests takes 10 GB, and the disk is small.
export CARGO_PROFILE_DEV_DEBUG=line-tables-only
