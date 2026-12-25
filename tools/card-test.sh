#!/bin/sh
# Tests capture and H.264 on a board, as root. Nothing else may use the video hardware, so stop the other server first.
# Usage: sh card-test.sh [seconds] [board]
# Works in its own folder only, next to the program `gluur`, and ends by itself. The result is in result.txt and out/sample.h264.
here=$(cd "$(dirname "$0")" && pwd) || exit 1
seconds=${1:-10}
board=${2:-nanokvm-pcie}
cd "$here" || exit 1
mkdir -p out || exit 1

test_all() {
    echo "info  $(./gluur --version), board $board"
    echo "info  encoder driver: $(cat /sys/module/soph_vc_driver/version 2>/dev/null || echo 'no version, so not ours')"
    if [ -r /usr/share/fw_vcodec/coda980.bin ]; then
        echo "info  encoder firmware: $(sha256sum /usr/share/fw_vcodec/coda980.bin | cut -c1-16)"
    else
        echo "FAIL  /usr/share/fw_vcodec/coda980.bin is missing"
    fi
    ls -l /dev/cvi-base /dev/cvi-sys /dev/cvi-vi /dev/cvi-vpss /dev/cvi-mipi-rx /dev/cvi_vc_enc0 /dev/mem 2>&1 | sed 's/^/info  /'
    ./gluur test-video "$seconds" --board "$board" --state out --fps 30 --kbps 3000 &
    pid=$!
    # The test has its own limits. This is for the case that a driver call never returns.
    limit=$((seconds + 60))
    while kill -0 $pid 2>/dev/null; do
        if [ $limit -le 0 ]; then
            echo "FAIL  no end in time; stopping it"
            kill $pid
            sleep 5
            break
        fi
        limit=$((limit - 1))
        sleep 1
    done
    wait $pid
    echo "info  exit code $?"
    head -n 3 /proc/cvitek/vb 2>/dev/null | sed 's/^/info  memory pools: /'
}
test_all 2>&1 | tee result.txt
