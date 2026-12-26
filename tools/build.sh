#!/bin/bash
# Build the release programs for this PC and for the SG2002, and for a Raspberry Pi with 64 bits, on the build machine:
#   tools/build.sh [cargo arguments]
# Results: out/x86_64/, out/riscv64/ and out/aarch64/.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
# With "dirty" when something was not committed. Without Git the version is the one in Cargo.toml.
GLUUR_VERSION=$(git describe --tags --dirty --match 'v[0-9]*' 2>/dev/null) || GLUUR_VERSION=
export GLUUR_VERSION
RV=riscv64gc-unknown-linux-musl
[ $# -gt 0 ] || set -- --workspace
# Side by side, each in its own folder: cargo would otherwise make one wait for the other.
T=$CARGO_TARGET_DIR
CARGO_TARGET_DIR=$T/card cargo build -q -j 4 --release --locked --target $RV "$@" & card=$!
CARGO_TARGET_DIR=$T cargo build -q -j 4 --release --locked "$@" & pc=$!
wait $card; wait $pc
# For any Linux PC: nothing from this machine is needed to run it.
PC=x86_64-unknown-linux-gnu
CARGO_TARGET_DIR=$T/watch RUSTFLAGS='-C target-feature=+crt-static --cfg getrandom_backend="linux_getrandom"' cargo build -q --release --locked --target $PC -p gluur-client -p gluur
PI=aarch64-unknown-linux-musl
CARGO_TARGET_DIR=$T/watch cargo build -q --release --locked --target $PI -p gluur-client -p gluur
mkdir -p out/riscv64 out/x86_64 out/aarch64
cp "$T/watch/$PI/release/gluur-peep" "$T/watch/$PI/release/gluur" out/aarch64/
[ -f "$T/card/$RV/release/gluur-peep" ] && cp "$T/card/$RV/release/gluur-peep" out/riscv64/
for b in gluur gluur-bench; do
    [ -f "$T/card/$RV/release/$b" ] && cp "$T/card/$RV/release/$b" out/riscv64/
    [ -f "$T/release/$b" ] && cp "$T/release/$b" out/x86_64/
done
cp "$T/watch/$PC/release/gluur-peep" "$T/watch/$PC/release/gluur" out/x86_64/
cp "$T/release/gluur-sign" out/x86_64/
# The server for tests of updates: only this one takes other keys than the built-in ones. It must never be released.
if [ "$*" = --workspace ]; then
    CARGO_TARGET_DIR=$T/card cargo build -q -j 4 --release --locked --target $RV --workspace --features gluur/test-keys & card=$!
    CARGO_TARGET_DIR=$T/watch RUSTFLAGS='-C target-feature=+crt-static --cfg getrandom_backend="linux_getrandom"' cargo build -q -j 4 --release --locked --target $PC -p gluur-client -p gluur --features gluur/test-keys
    wait $card
    mkdir -p out/test/riscv64 out/test/x86_64
    cp "$T/card/$RV/release/gluur" out/test/riscv64/
    cp "$T/watch/$PC/release/gluur" out/test/x86_64/
fi
for f in out/riscv64/* out/aarch64/*; do
    file "$f" 2>/dev/null || true
    if "$X/bin/riscv64-linux-gnu-readelf" -l "$f" | grep -q INTERP; then echo "$f is not static" >&2; exit 1; fi
done
ls -l out/*/
