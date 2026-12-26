# Source this for tests in a small virtual machine, after tools/env.sh. A kernel of Ubuntu, because Debian's have no gpio-sim, and the modules
# that these tests need. The first time it is downloaded; apt checks the signatures.
M=$NK/machine/root
D=$NK/machine/ubuntu
modules=(gpio-sim dev-sync-probe cuse uinput)
if [ ! -e "$D/done-2" ]; then
    mkdir -p "$D"/{state/lists/partial,cache/archives/partial,debs,key,root}
    (cd "$D/key" && apt-get download ubuntu-keyring && dpkg -x ubuntu-keyring_*.deb .)
    : >"$D/status"
    echo "deb [arch=amd64 signed-by=$D/key/usr/share/keyrings/ubuntu-archive-keyring.gpg] http://archive.ubuntu.com/ubuntu noble-updates main" >"$D/sources.list"
    apt=(-o "Dir::State=$D/state" -o "Dir::State::status=$D/status" -o "Dir::Cache=$D/cache" -o "Dir::Etc::sourcelist=$D/sources.list"
        -o Dir::Etc::sourceparts=/dev/null -o APT::Architecture=amd64 -o APT::Architectures=amd64)
    apt-get "${apt[@]}" -qq update
    v=$(apt-cache "${apt[@]}" depends linux-image-generic | awk '/Depends: linux-image-[0-9]/ { print $2; exit }')
    v=${v#linux-image-}
    files=("${modules[@]/#/*/}") && files=("${files[@]/%/.ko*}")
    (cd "$D/debs"
        apt-get "${apt[@]}" download "linux-image-$v" "linux-modules-$v" "linux-modules-extra-$v"
        # Only the kernel and these modules: everything together is large.
        dpkg-deb --fsys-tarfile linux-image-*.deb | tar -xO "./boot/vmlinuz-$v" >../root/vmlinuz
        for f in linux-modules-*.deb; do
            dpkg-deb --fsys-tarfile "$f" | tar -x -C ../root --wildcards "${files[@]}" 2>/dev/null || true
        done
        rm ./linux-*.deb)
    for m in "${modules[@]}"; do find "$D/root/lib" -name "$m.ko.zst" -exec zstd -dqf {} -o "$D/root/$m.ko" \;; done
    # `cuse` is missing here if the kernel has it inside.
    [ -s "$D/root/gpio-sim.ko" ]
    touch "$D/done-2"
fi
