#!/bin/bash
# Makes the Debian package for a Raspberry Pi 4 with 64 bits, on the build machine:
#   tools/build-deb.sh       after tools/build.sh, which makes out/aarch64/gluur
# Result: out/deb/gluur_VERSION_arm64.deb. The same commit always gives the same package.
set -euo pipefail
umask 022
cd "$(dirname "$0")/.."
. tools/env.sh
P=packaging/debian
# As the program says it, see `GLUUR_VERSION`.
is=$(git describe --tags --dirty --match 'v[0-9]*' | sed 's/^v//; s/-\([0-9]*\)-g/+\1.g/; s/-dirty$/.dirty/')
grep -aqF "$is" out/aarch64/gluur || { echo "out/aarch64/gluur is not version $is; run tools/build.sh first" >&2; exit 1; }
# For Debian 0.1.0~dev.5 comes before 0.1.0.
version=${is/-dev./~dev.}
SOURCE_DATE_EPOCH=$(git log -1 --format=%ct)
export SOURCE_DATE_EPOCH
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
D=$W/gluur
doc=$D/usr/share/doc/gluur
install -d -m 755 "$D/DEBIAN" "$doc"
install -D -m 755 out/aarch64/gluur "$D/usr/bin/gluur"
install -D -m 644 $P/gluur.service "$D/usr/lib/systemd/system/gluur.service"
install -D -m 644 $P/gluur.sysusers "$D/usr/lib/sysusers.d/gluur.conf"
install -D -m 644 $P/gluur.modules "$D/usr/lib/modules-load.d/gluur.conf"
install -D -m 644 $P/gluur.default "$D/etc/default/gluur"
install -m 644 $P/README.Debian gluur.toml.example packaging/pikvm/config-*.txt "$doc/"
python3 tools/licences.py aarch64-unknown-linux-musl >"$doc/copyright"
gzip -9n <"$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" >"$doc/COPYRIGHT-library.html.gz"
who=$(git log -1 --format='%an <%ae>')
printf 'gluur (%s) unstable; urgency=medium\n\n  * See the tags in the source code.\n\n -- %s  %s\n' "$version" "$who" \
    "$(LC_ALL=C date -u -R -d "@$SOURCE_DATE_EPOCH")" | gzip -9n >"$doc/changelog.gz"
for f in preinst postinst prerm postrm; do install -m 755 $P/$f "$D/DEBIAN/"; done
echo /etc/default/gluur >"$D/DEBIAN/conffiles"
cat >"$D/DEBIAN/control" <<CONTROL
Package: gluur
Version: $version
Architecture: arm64
Maintainer: $who
Installed-Size: $(du -k --apparent-size -s --exclude=DEBIAN "$D" | cut -f1)
Depends: systemd
Section: admin
Priority: optional
Description: see and control a computer from a browser (KVM over IP)
 The server takes the picture of another computer from an HDMI HAT or a USB
 capture stick, and shows it in a browser with WebRTC. This package is for a
 Raspberry Pi 4 with a system of 64 bits, and for PiKVM V3 and V4. It is
 experimental.
CONTROL
(cd "$D" && find . -path ./DEBIAN -prune -o -type f -printf '%P\0' | LC_ALL=C sort -z | xargs -0 md5sum >DEBIAN/md5sums)
find "$D" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
rm -rf out/deb; mkdir -p out/deb
dpkg-deb --root-owner-group -Zxz --build "$D" out/deb/ >/dev/null
(cd out/deb && sha256sum ./*.deb | sed 's|\./||' >SHA256SUMS)
dpkg-deb -I out/deb/*.deb | sed -n '/Package/,$p'; dpkg-deb -c out/deb/*.deb; cat out/deb/SHA256SUMS
