# Source this on the build machine. Own target folder; the shared toolchain and crates are only read.
. "$(dirname "${BASH_SOURCE[0]}")/../env.sh"
export CARGO_TARGET_DIR=/home/claude/nk/jetkvm/target
export ARM=armv7-unknown-linux-musleabihf
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_LINKER=rust-lld
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUSTFLAGS="--sysroot=/home/claude/nk/jetkvm/sysroot -Clinker-flavor=ld.lld -Clink-self-contained=yes -Ctarget-feature=+crt-static -Ctarget-cpu=cortex-a7 --cfg getrandom_backend=\"linux_getrandom\""
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_MUSLEABIHF_RUNNER=/home/claude/nk/qemu-riscv64/root/usr/bin/qemu-arm
C=/home/claude/nk/jetkvm/cross-arm/root/usr
export LD_LIBRARY_PATH=$C/lib/x86_64-linux-gnu:$LD_LIBRARY_PATH
export CC_armv7_unknown_linux_musleabihf=$C/bin/arm-linux-gnueabihf-gcc
export AR_armv7_unknown_linux_musleabihf=$C/bin/arm-linux-gnueabihf-ar
export CFLAGS_armv7_unknown_linux_musleabihf="-isystem $C/arm-linux-gnueabihf/include -U_FORTIFY_SOURCE -fno-stack-protector -mcpu=cortex-a7 -mfpu=neon-vfpv4 -mfloat-abi=hard"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
