#!/bin/bash
# Rockchip's library `mpp` for the encoder of the Comet, as static libraries, on the build machine:
#   tools/mpp/build.sh aarch64|x86_64      result in $NK/comet/mpp-<name>: librockchip_mpp.a and include/
# x86_64 is only for the test with a simulated driver, and uses the glibc of the build machine. The archive mpp.tgz must be in $NK/comet; it is that of the commit below.
set -euo pipefail
cd "$(dirname "$0")/../.."
. tools/env.sh
COMMIT=9b56348cc61393c84662e6d6dd78feae67773a36
# The archive of https://github.com/rockchip-linux/mpp/archive/$COMMIT.tar.gz, with the same contents as this commit in Git.
SUM=a606079e982cca6d25a00fb3f6684f925b5944f30d88921bb9ab9f8482ee8c68
C=$NK/comet; T=$C/tools/root/usr; O=$C/mpp-$1; W=$C/build-$1
export LD_LIBRARY_PATH=$LD_LIBRARY_PATH:$T/lib/x86_64-linux-gnu
echo "$SUM  $C/mpp.tgz" | sha256sum -c --quiet
rm -rf "$W" "$O"; mkdir -p "$W/src" "$W/out" "$O"
tar xzf "$C/mpp.tgz" -C "$W/src" --strip-components=1
case $1 in
    aarch64) cc=$CC_aarch64_unknown_linux_musl; pre=${cc%gcc}
        # The headers of musl, Debian's package musl-dev for arm64, unpacked in $NK/comet/musl/root. With those of glibc it would not link,
        # and structures could differ. The ones of Linux come from the cross compiler.
        rm -rf "$C/linux-headers"; mkdir -p "$C/linux-headers"
        for d in linux asm asm-generic; do ln -s "$A/aarch64-linux-gnu/include/$d" "$C/linux-headers/$d"; done
        flags="-nostdinc -isystem $($cc -print-file-name=include) -isystem $C/musl/root/usr/include/aarch64-linux-musl -isystem $C/linux-headers"
        flags+=" -U_FORTIFY_SOURCE -fno-stack-protector -mno-outline-atomics" ;;
    x86_64) cc=gcc; pre=; flags="-U_FORTIFY_SOURCE -fno-stack-protector" ;;
    *) echo "aarch64 or x86_64"; exit 2 ;;
esac
off=(-DENABLE_VPROC=OFF); for x in AVSD AVS2D H263D H264D H265D MPEG2D MPEG4D VP8D VP9D JPEGD AV1D H265E JPEGE VP8E; do off+=("-DENABLE_$x=OFF"); done
"$T/bin/cmake" -S "$W/src" -B "$W/out" -DCMAKE_BUILD_TYPE=Release -DBUILD_TEST=OFF -DBUILD_SHARED_LIBS=OFF \
    -DCMAKE_SYSTEM_NAME=Linux -DCMAKE_SYSTEM_PROCESSOR="$1" -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
    -DCMAKE_C_COMPILER="$cc" -DCMAKE_CXX_COMPILER="${MPP_CXX:-/bin/true}" -DCMAKE_CXX_COMPILER_WORKS=1 -DCMAKE_AR="$(command -v "${pre}ar")" \
    -DCMAKE_LINKER="$(command -v "${pre}ld")" -DCMAKE_STRIP="$(command -v "${pre}strip")" -DCMAKE_RANLIB="$(command -v "${pre}ranlib")" \
    -DCMAKE_C_FLAGS="$flags -ffunction-sections -fdata-sections" "${off[@]}" >"$W/cmake.log" 2>&1 || { tail -30 "$W/cmake.log"; exit 1; }
"$T/bin/cmake" --build "$W/out" --target rockchip_mpp_static -j6 >"$W/make.log" 2>&1 || { grep -nE 'error|Error' "$W/make.log" | head -20; exit 1; }
a=$(find "$W/out" -name librockchip_mpp.a | head -1)
# The library starts itself in every program that contains it, and opens devices. In ours only one role may do that, so `glue.c` calls these
# functions when it is time. So it becomes one object, with the functions in their order between two names, in a section that nothing runs.
cat >"$W/start.ld" <<'L'
SECTIONS {
    mpp_start : {
        gluur_mpp_first = .;
        KEEP(*(SORT_BY_INIT_PRIORITY(.init_array.*)))
        KEEP(*(.init_array))
        gluur_mpp_last = .;
    }
    mpp_end : { *(.fini_array.* .fini_array) }
}
L
"${pre}ld" -r -T "$W/start.ld" -o "$W/mpp.o" --whole-archive "$a"
# Files are opened through `glue.c`, which opens nothing any more once the role has given up its rights.
names=(--redefine-sym open=gluur_mpp_file --redefine-sym open64=gluur_mpp_file64)
if [ "$1" = x86_64 ]; then
    # In the test it talks to `simulated.c` of the crate `board-rockchip`, and nothing else in the program does.
    for x in access ioctl fopen fopen64; do names+=(--redefine-sym "$x=simulated_$x"); done
fi
"${pre}objcopy" "${names[@]}" "$W/mpp.o"
rm -f "$O/librockchip_mpp.a"; "${pre}ar" rcs "$O/librockchip_mpp.a" "$W/mpp.o"
cp -r "$W/src/inc" "$O/include"; cp "$W/src/LICENSES/"* "$O/"; echo "$COMMIT" >"$O/commit"
if "${pre}objdump" -h "$W/mpp.o" | grep -E '\.(init_array|fini_array|ctors|dtors)'; then echo "it would still start itself"; exit 1; fi
echo "functions at the start, in order:"; "${pre}objdump" -r -j mpp_start "$W/mpp.o" | awk '/R_/{print $3}' | tr '\n' ' '; echo
ls -l "$O"; rm -rf "$W/src" "$W/out"
