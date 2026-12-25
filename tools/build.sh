#!/bin/bash
# Build the release programs for this PC and for the SG2002, on the build machine:
#   GET='out' WITH_ALL= tools/build.sh [cargo arguments]
# Results: out/x86_64/ and out/riscv64/.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
RV=riscv64gc-unknown-linux-musl
[ $# -gt 0 ] || set -- --workspace
# Side by side, each in its own folder: cargo would otherwise make one wait for the other.
T=$CARGO_TARGET_DIR
CARGO_TARGET_DIR=$T/card cargo build -j 4 --release --locked --target $RV "$@" 2>&1 | grep -v Compiling & card=$!
CARGO_TARGET_DIR=$T cargo build -j 4 --release --locked "$@" 2>&1 | grep -v Compiling & pc=$!
wait $card; wait $pc
mkdir -p out/riscv64 out/x86_64
for b in gluur gluur-bench; do
    [ -f "$T/card/$RV/release/$b" ] && cp "$T/card/$RV/release/$b" out/riscv64/
    [ -f "$T/release/$b" ] && cp "$T/release/$b" out/x86_64/
done
for f in out/riscv64/*; do
    file "$f" 2>/dev/null || true
    if "$X/bin/riscv64-linux-gnu-readelf" -l "$f" | grep -q INTERP; then echo "$f is not static" >&2; exit 1; fi
done
ls -l out/*/
