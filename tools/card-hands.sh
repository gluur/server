#!/bin/sh
# The tests of s8-host-control.md, section 8, on a card, as root: USB device, virtual drive and power buttons. One step at a time:
#
#   sh card-hands.sh <step>
#
# Each step only makes the USB device "gluur", presses the buttons that it names, and lets go of them at its end. No step loads a driver,
# sets up a line or touches another one. Nothing else may use the USB port at the same time. README.md says what to look at.
#
#   look           reads only: lines, USB controller, state
#   buttons        1: each button for half a second. Nothing may be connected to the button cable, except a meter
#   light          1: shows the power light for 30 s
#   killed         2: kills the processes in the middle of a press. Same warning
#   restart        2: restarts the card in the middle of a press. Same warning
#   image          7: whether the kernel takes an image from the drive role. No computer needed
#   writes [wake]  4, 5, 12: 120 s of reports with nothing pressed, and what the kernel answers. With `wake` also to a sleeping computer
#   serve          3, 8, 10, 11: the server for 30 minutes, for the page and for `gluur-peep` on the connected computer
#   letters <ms>   6: 40 known lines, with this time between reports. An empty text field must be open on the computer
#   end            takes the USB device away
#
# USB_ID must be set for the steps with USB, for example USB_ID=1234:abcd. Without it there is no USB device. Steps that press buttons need BUTTONS=free.
# Without that the server gets no lines, so that nothing touches them.
# On a PCIe card the steps with USB also need USB_ON_CARD=free: the computer in which the card sits must not get any input.
# `letters` types Enter too, and needs TEXT_FIELD=open. BOARD is nanokvm-pcie if not set. The video hardware is left alone unless VIDEO=on.
here=$(cd "$(dirname "$0")" && pwd) || exit 1
cd "$here" || exit 1
board=${BOARD:-nanokvm-pcie}
label=3020000.gpio
# The folder of that GPIO chip. Its number is not fixed. If it is not there, no line is found.
chip=
for c in "${LINES_AT:-/sys/class/gpio}"/chip[0-9]*; do
    [ "$(cat "$c/label" 2>/dev/null)" = "$label" ] && chip=$c
done
chip=${chip:-$here/no-chip}
state="$here/hands-state"
log="$here/hands-server.log"
G=/sys/kernel/config/usb_gadget
pid=

say() { echo "$*" | tee -a "$here/hands-steps.txt"; }
level() { cat "$chip/gpio$1/value" 2>/dev/null; }
off() {
    [ -n "$touched" ] || return
    echo 0 >"$chip/gpio23/value"; echo 0 >"$chip/gpio25/value"
    say "info  at the end: power $(level 23), reset $(level 25)"
}
finish() {
    [ -n "$pid" ] && kill "$pid" 2>/dev/null
    off
}
trap 'finish; exit 1' INT TERM HUP
need_buttons() {
    [ "$BUTTONS" = free ] || { say "FAIL  set BUTTONS=free, and only when no computer is on the button cable"; exit 1; }
    kind=$(cat "${KIND_AT:-/etc/kvm/hw}" 2>/dev/null)
    case "$board $kind" in "nanokvm-pcie pcie" | "nanokvm-cube beta") ;; *) say "FAIL  the device says \"$kind\", so the lines may mean something else"; exit 1 ;; esac
    [ -d "$chip" ] || { say "FAIL  there is no GPIO chip $label"; exit 1; }
    for n in 23 25; do
        [ "$(cat "$chip/gpio$n/direction" 2>/dev/null)" = out ] || { say "FAIL  line $n is not set up as an output"; exit 1; }
    done
    touched=yes
}
need_usb() {
    [ -n "$USB_ID" ] || { say "FAIL  set USB_ID"; exit 1; }
    kind=$(cat "${KIND_AT:-/etc/kvm/hw}" 2>/dev/null)
    case "$kind $USB_ON_CARD" in "beta "* | "pcie free") ;; *) say "FAIL  no USB device on a device of the type \"$kind\""; exit 1 ;; esac
}
# Starts a server that is not set up yet, and waits for its code.
server() {
    rm -rf "$state"
    mkdir -p "$state" || exit 1
    # A folder that is not there: then the server says that there are no buttons.
    [ "$BUTTONS" = free ] && at=${LINES_AT:-} || at=$here/no-lines
    : >"$log"
    ./gluur run --board "$board" --video "${VIDEO:-off}" --state "$state" --listen 0.0.0.0:8443 --usb-id "${USB_ID:-none}" ${at:+--buttons-at "$at"} --key-pace "${pace:-${PACE:-5}}" >"$log" 2>&1 &
    pid=$!
    echo $pid >server.pid
    tries=0
    until grep -q 'web: listening' "$log" || [ $tries = 30 ]; do sleep 1; tries=$((tries + 1)); done
    grep -q 'web: listening' "$log" || { say "FAIL  the server does not start"; cat "$log"; finish; exit 1; }
    sleep 3
    if [ -n "$USB_ID" ] && [ -z "$(cat "$G/gluur/UDC" 2>/dev/null)" ]; then
        say "FAIL  the server made no USB device: $(grep -i 'usb' "$log" | tail -n 2)"; finish; exit 1
    fi
}
watch() { ./gluur-peep 127.0.0.1:8443 "$@" 2>&1 | tee -a "$here/hands-steps.txt"; }
stop() {
    grep '^start: \|^input: \|^drive: ' "$log" | grep -v 'video role ended' | sed 's/^/log   /' | tail -n 40 | tee -a "$here/hands-steps.txt"
    kill $pid 2>/dev/null
    wait $pid 2>/dev/null
    pid=
}

step=$1
say "== $step $2, $(date), $(uname -r)"
case $step in
look)
    say "info  type: $(cat /etc/kvm/hw 2>&1)"
    [ -d "$chip" ] && say "info  GPIO chip $label: $chip" || say "FAIL  there is no GPIO chip $label"
    for n in 23 24 25; do say "info  line $n: $(cat "$chip/gpio$n/direction" 2>&1), $(level $n)"; done
    c=$(ls /sys/class/udc 2>/dev/null)
    say "info  controller: $c, $(cat "/sys/class/udc/$c/state" 2>&1), $(cat "/sys/class/udc/$c/current_speed" 2>&1), suspended $(cat "/sys/class/udc/$c/device/gadget/suspended" 2>&1)"
    say "info  role: $(cat /proc/cviusb/otg_role 2>&1)"
    for g in "$G"/*/; do [ -d "$g" ] && say "info  USB device $g: \"$(cat "$g/UDC")\", $(ls "$g/functions" | tr '\n' ' ')"; done
    for p in /proc/[0-9]*; do
        for f in "$p"/fd/*; do
            case "$(readlink "$f" 2>/dev/null)" in
            /dev/hidg* | /dev/cvi-* | /dev/cvi_* | /dev/watchdog*) say "info  process ${p#/proc/} ($(cat "$p/comm")) has $(readlink "$f")" ;;
            esac
        done
    done
    ;;
buttons)
    need_buttons
    for n in 23 25; do
        say "info  line $n: $(level $n) before"
        echo 1 >"$chip/gpio$n/value"; now=$(level $n); sleep 0.5; echo 0 >"$chip/gpio$n/value"
        if [ "$now $(level $n)" = "1 0" ]; then say "ok    line $n was 1 for half a second. What did the meter show?"; else say "FAIL  line $n: $now, then $(level $n)"; fi
        sleep 3
    done
    ;;
light)
    say "info  connect and disconnect the light now"
    last=
    n=0
    while [ $n -lt 300 ]; do
        now=$(level 24)
        [ "$now" = "$last" ] || say "info  after $((n / 10)) s: $now"
        last=$now
        sleep 0.1; n=$((n + 1))
    done
    ;;
killed)
    need_buttons
    server
    watch hands "$chip" buttons
    stop
    ;;
restart)
    need_buttons
    server
    watch hands "$chip" hold
    say "info  line 23 is $(level 23) and the card restarts now. Does the meter show a press that does not end?"
    sync
    reboot -f
    ;;
image)
    need_usb
    server
    watch drive 8
    stop
    ;;
writes)
    need_usb
    # The device stays when the server ends.
    server; stop
    ./gluur-peep writes "${SECONDS_LONG:-120}" ${2:+wake} 2>&1 | tee -a "$here/hands-steps.txt"
    ;;
serve)
    need_usb
    server
    say "info  https://<address of the card>:8443"
    n=0
    while [ $n -lt "${SECONDS_LONG:-1800}" ] && kill -0 $pid 2>/dev/null; do sleep 1; n=$((n + 1)); done
    stop
    ;;
letters)
    need_usb
    [ "$TEXT_FIELD" = open ] || { say "FAIL  this types lines with Enter into the computer. Set TEXT_FIELD=open when an empty text field is open there"; exit 1; }
    case $2 in '' | *[!0-9]*) say "FAIL  say how many ms"; exit 1 ;; esac
    pace=$2
    server
    watch hands "$chip" letters
    stop
    ;;
end)
    if [ -d "$G/gluur" ]; then
        g=$G/gluur
        echo >"$g/UDC"
        rm "$g"/configs/c.1/hid.* "$g"/configs/c.1/mass_storage.*
        rmdir "$g"/configs/c.1/strings/0x409 "$g"/configs/c.1 "$g"/functions/mass_storage.drive/lun.1 "$g"/functions/* "$g"/strings/0x409 "$g"
    fi
    if [ -d "$G/gluur" ]; then say "FAIL  the USB device is still there"; else say "ok    the USB device is gone"; fi
    ;;
*)
    sed -n '2,/^here=/p' "$0" | grep '^#'
    exit 2
    ;;
esac
off
say "== END $step"
