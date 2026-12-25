#!/bin/sh
# Tests the page in headless Chromium on the build machine. Pictures of the screens go to out/pictures.
set -e
. tools/env.sh
C=$NK/chromium/root/usr/lib
L=$C/x86_64-linux-gnu
printf '#!/bin/sh\nLD_LIBRARY_PATH=%s:%s/pulseaudio exec %s/chromium/chromium-headless-shell --no-sandbox "$@"\n' "$L" "$L" "$C" > "$NK/chromium/run"
chmod +x "$NK/chromium/run"
printf '<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd"><fontconfig><dir>%s</dir><cachedir>%s</cachedir><match><edit name="family" mode="prepend" binding="strong"><string>DejaVu Sans</string></edit></match></fontconfig>' \
  "$NK/chromium/root/usr/share/fonts" "$NK/chromium/font-cache" > "$NK/chromium/fonts.conf"
export FONTCONFIG_FILE=$NK/chromium/fonts.conf
rm -rf out/pictures && mkdir -p out/pictures
r=0
GLUUR_BROWSER=$NK/chromium/run GLUUR_PICTURES=$PWD/out/pictures \
  cargo test -q -p gluur --test browser -- --ignored --nocapture || r=$?
for f in out/pictures/*.b64; do [ -e "$f" ] || break; base64 -d "$f" > "${f%.b64}"; rm "$f"; done
exit $r
