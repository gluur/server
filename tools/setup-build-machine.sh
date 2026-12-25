#!/bin/bash
# Prepare the build machine: pinned Rust, cargo-deny and a cross C compiler, all under /home/claude/nk.
# Safe to run again.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
rust() {
    rustup toolchain install 2>&1 | tail -3
    [ -x "$CARGO_HOME/bin/cargo-deny" ] || cargo install cargo-deny --locked 2>&1 | tail -1
}
cross() {
    local D=$NK/cross-riscv64
    [ -e "$D/done" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks --no-replaces --no-enhances \
        gcc-riscv64-linux-gnu libc6-dev-riscv64-cross | grep '^[a-z]' | sort -u |
        while read -r p; do dpkg -s "$p" >/dev/null 2>&1 || echo "$p"; done > ../need.txt
    # apt checks the signatures and hashes.
    xargs apt-get download < ../need.txt
    ls ./*.deb | xargs -P 6 -I{} dpkg -x {} ../root
    touch ../done
}
qemu() {
    local D=$NK/qemu-riscv64
    [ -x "$D/root/usr/bin/qemu-riscv64" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-get download qemu-user
    dpkg -x qemu-user_*.deb ../root
}
rust & r=$!
(qemu) & q=$!
(cross) & c=$!
wait $r; wait $c; wait $q
rustc -V
"$CC_riscv64gc_unknown_linux_musl" --version | head -1
