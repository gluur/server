#!/bin/bash
# Runs the whole role for the video with Rockchip's library and a chip that does not exist, on the build machine, after `build.sh x86_64`:
#   tools/mpp/test-role.sh
# It shows that the library works behind the filter of the role, and that each of its threads has that filter.
set -euo pipefail
cd "$(dirname "$0")/../.."
. tools/env.sh
export GLUUR_MPP=$NK/comet/mpp-x86_64
cargo build -q -p gluur --features mpp-simulated
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
"$CARGO_TARGET_DIR/debug/gluur" test-video 8 --board comet-poe --state "$W/state" --video-input pattern >"$W/log" 2>&1 & p=$!
sleep 4
threads=0 open=0
for q in $(pgrep -P $p); do
    for t in /proc/"$q"/task/*; do
        threads=$((threads + 1)); grep -q '^Seccomp:.*2' "$t/status" || { open=$((open + 1)); echo "no filter: $q $(cat "$t/comm")"; }
        echo "thread: $(cat "$t/comm")"
    done
done
wait $p || { cat "$W/log"; exit 1; }
cat "$W/log"
echo "$threads threads, $open without a filter"
[ $threads -gt 1 ] && [ $open = 0 ] && grep -q 'encoder of the RV1126B' "$W/log" && echo "test-role: PASS"
