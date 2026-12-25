#!/bin/bash
# All checks that need no browser and no root, on the build machine, each with a time limit:
#   tools/check.sh
# Everything that a check started ends with it. A server that stays behind would keep the lock of the build machine.
# LIMIT is the time for one check in seconds. The test programs run side by side, except the two that measure the video.
cd "$(dirname "$0")/.." || exit 1
. tools/env.sh
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
check() {
    timeout --kill-after=10 "${LIMIT:-300}" "$@"
    local result=$?
    [ $result = 124 ] || [ $result = 137 ] && echo "stopped after ${LIMIT:-300} s"
    [ $result = 0 ] && echo "ok    $*" || { echo "FAIL  $*"; touch "$OUT/failed"; }
}
check cargo fmt --all --check
check cargo deny check
check cargo clippy -q --workspace --all-targets -- -D warnings
check cargo clippy -q --target riscv64gc-unknown-linux-musl -p gluur -- -D warnings
check cargo test -q --workspace --no-run
if [ ! -e "$OUT/failed" ]; then
    check cargo test -q --workspace --exclude gluur >"$OUT/1-others" 2>&1 &
    check cargo test -q -p gluur --bins >"$OUT/2-program" 2>&1 &
    for t in crates/gluur/tests/*.rs; do
        t=$(basename "$t" .rs)
        [ "$t" = card_test ] || [ "$t" = live ] && continue
        check cargo test -q -p gluur --test "$t" >"$OUT/3-$t" 2>&1 &
    done
    wait
    # These two measure how pictures arrive, and next to all the others there is not enough time for them.
    for t in live card_test; do check cargo test -q -p gluur --test $t >"$OUT/3-$t" 2>&1; done
    cat "$OUT"/[123]-*
fi
[ ! -e "$OUT/failed" ]
