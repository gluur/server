#!/bin/bash
# All checks that need no browser and no root, on the build machine, each with a time limit:
#   tools/check.sh [arguments for cargo test]
# Everything that a check started ends with it. A server that stays behind would keep the lock of the build machine.
# LIMIT is the time for one check in seconds.
cd "$(dirname "$0")/.." || exit 1
. tools/env.sh
failed=0
check() {
    timeout --kill-after=10 "${LIMIT:-300}" "$@"
    local result=$?
    [ $result = 124 ] || [ $result = 137 ] && echo "stopped after ${LIMIT:-300} s"
    [ $result = 0 ] && echo "ok    $*" || { echo "FAIL  $*"; failed=1; }
}
check cargo fmt --all --check
check cargo clippy -q --workspace --all-targets -- -D warnings
check cargo clippy -q --target riscv64gc-unknown-linux-musl -p gluur -- -D warnings
check cargo test -q "${@:---workspace}"
check cargo deny check
exit $failed
