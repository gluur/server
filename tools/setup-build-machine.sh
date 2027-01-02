#!/bin/bash
# Prepare the build machine: pinned Rust, cargo-deny, a cross C compiler and esbuild, all in the folder of tools/env.sh.
# Safe to run again.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
rust() {
    # Rust for all users: it must have everything in rust-toolchain.toml already, because we cannot write there.
    if [ -w "$RUSTUP_HOME" ] || [ ! -e "$RUSTUP_HOME" ]; then rustup toolchain install 2>&1 | tail -3; else rustc -V && cargo clippy -V && cargo fmt --version; fi
    [ -x "$CARGO_HOME/bin/cargo-deny" ] || cargo install cargo-deny --locked 2>&1 | tail -1
}
cross() {
    local D=$NK/cross-$1
    [ -e "$D/done" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-cache depends --recurse --no-recommends --no-suggests --no-conflicts --no-breaks --no-replaces --no-enhances \
        gcc-$2-linux-gnu libc6-dev-$3-cross | grep '^[a-z]' | sort -u |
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
# Puts the JavaScript of the page into one file. Only the build uses it.
bundler() {
    local D=$NK/esbuild
    [ -x "$D/root/usr/bin/esbuild" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-get download esbuild=0.25.5-1+b1
    echo "6f8b5c909fc6ed4f9baf78dfb1e492fb61264c88b41a442b05c463cc13117729  $(echo esbuild_*.deb)" | sha256sum -c --quiet
    dpkg -x esbuild_*.deb ../root
}
# A small virtual machine, for tests that need root.
machine() {
    local D=$NK/machine
    [ -e "$D/done" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-get install -s --no-install-recommends qemu-system-x86 qemu-system-riscv | awk '/^Inst/ { print $2 }' > ../need.txt
    xargs apt-get download busybox-static < ../need.txt
    ls ./*.deb | xargs -P 6 -I{} dpkg -x {} ../root
    # The same Debian for the chip of the card: a kernel and busybox, from a package list of its own.
    local R=$NK/machine/riscv64
    mkdir -p "$R"/{state/lists/partial,cache/archives/partial,debs,root}
    : > "$R/status"
    echo "deb [arch=riscv64 signed-by=/usr/share/keyrings/debian-archive-keyring.gpg] http://deb.debian.org/debian trixie main" > "$R/sources.list"
    local apt=(-o "Dir::State=$R/state" -o "Dir::State::status=$R/status" -o "Dir::Cache=$R/cache" -o "Dir::Etc::sourcelist=$R/sources.list"
        -o Dir::Etc::sourceparts=/dev/null -o APT::Architecture=riscv64 -o APT::Architectures=riscv64)
    apt-get "${apt[@]}" -qq update
    local kernel
    kernel=$(apt-cache "${apt[@]}" depends linux-image-riscv64 | awk '/Depends: linux-image/ { print $2; exit }')
    cd "$R/debs"
    apt-get "${apt[@]}" download busybox-static "$kernel"
    ls ./*.deb | xargs -P 2 -I{} dpkg -x {} ../root
    touch "$NK/machine/done"
}
# For tools/test-net.sh: a wireless network, and the program that connects to it.
radio() {
    local D=$NK/radio
    [ -e "$D/done" ] && return
    mkdir -p "$D/debs" "$D/root"
    cd "$D/debs"
    apt-get install -s --no-install-recommends wpasupplicant hostapd | awk '/^Inst/ { print $2 }' > ../need.txt
    xargs apt-get download < ../need.txt
    ls ./*.deb | xargs -P 4 -I{} dpkg -x {} ../root
    touch ../done
}
rust & r=$!
bundler & b=$!
(radio) & w=$!
(machine) & m=$!
(qemu) & q=$!
(cross riscv64 riscv64 riscv64; cross aarch64 aarch64 arm64) & c=$!
wait $r; wait $c; wait $q; wait $m; wait $w; wait $b
rustc -V
"$CC_riscv64gc_unknown_linux_musl" --version | head -1
