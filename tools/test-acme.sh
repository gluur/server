#!/bin/bash
# Gets certificates from two real ACME servers, Pebble and step-ca, on this computer only:
#   tools/test-acme.sh
# The programs `pebble`, `step` and `step-ca` must be in $NK/acme already. This downloads nothing. When one is not there,
# the result is not a pass. All runs in a network of its own in which there is nothing but this computer.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
if [ -z "${1:-}" ]; then
    # Each server with each test, side by side. Most of the time they wait.
    cargo test --offline -q -p gluur --test acme --no-run
    L=$(mktemp -d)
    trap 'rm -rf "$L"' EXIT
    bad=0
    for s in pebble step-ca; do for t in failure_changes_nothing next_one_before_the_end; do
        # The second one gives the user its own number back. As root the server would want a real device.
        (unshare -rn sh -c 'ip link set lo up && exec unshare -U --map-user="$1" --map-group="$2" "$3" "$4" "$5"' - \
            "$(id -u)" "$(id -g)" "$PWD/tools/test-acme.sh" $s $t >"$L/$s-$t" 2>&1 && touch "$L/$s-$t.good") &
    done; done
    wait
    for f in pebble-failure_changes_nothing pebble-next_one_before_the_end step-ca-failure_changes_nothing step-ca-next_one_before_the_end; do
        if [ -e "$L/$f.good" ]; then echo "== $f: passed"; else echo "== $f: FAILED"; bad=1; fi
        cat "$L/$f"
    done
    [ $bad = 0 ] && echo "result: PASS"
    exit $bad
fi
A=$NK/acme
W=$(mktemp -d)
trap 'rm -rf "$W"' EXIT
# The device listens here, and the servers look for the proof at this port instead of 443.
P=14443

# try ADDRESS ROOT SIGNS TEST: `$W/run LIFE` starts the server. SIGNS is `yes` if the root of its own certificate signs those for others too.
try() {
    chmod 755 "$W/run"
    if ! GLUUR_ACME=$1 GLUUR_ACME_ROOT=$2 GLUUR_ACME_SIGNS=$3 GLUUR_ACME_PORT=$P GLUUR_ACME_RUN=$W/run \
        cargo test --offline -q -p gluur --test acme -- --ignored --nocapture "$4"; then
        tail -n 40 "$W/log"
        exit 1
    fi
}

if [ "$1" = pebble ]; then
    # A root, and a certificate for the server itself. For others it signs with another root, which is new at each start.
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -days 2 -subj "/CN=test root" -keyout "$W/root.key" -out "$W/root.pem" 2>/dev/null
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -subj "/CN=test" -keyout "$W/own.key" -out "$W/own.csr" 2>/dev/null
    printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n' >"$W/ext"
    openssl x509 -req -in "$W/own.csr" -CA "$W/root.pem" -CAkey "$W/root.key" -CAcreateserial -days 2 -extfile "$W/ext" -out "$W/own.pem" 2>/dev/null
    cat >"$W/run" <<SH
#!/bin/sh
cat >"$W/pebble.json" <<JSON
{ "pebble": { "listenAddress": "127.0.0.1:14000", "managementListenAddress": "127.0.0.1:15000", "certificate": "$W/own.pem", "privateKey": "$W/own.key",
  "httpPort": 14080, "tlsPort": $P, "ocspResponderURL": "", "externalAccountBindingRequired": false, "domainBlocklist": ["blocked.example"],
  "profiles": { "default": { "description": "test", "validityPeriod": \$1 } } } }
JSON
export PEBBLE_VA_NOSLEEP=1
exec "$A/pebble" -config "$W/pebble.json" >>"$W/log" 2>&1
SH
    try https://127.0.0.1:14000/dir "$W/root.pem" no "$2"
else
    export STEPPATH=$W/step
    C=$STEPPATH/config/ca.json
    openssl rand -hex 20 >"$W/word"
    "$A/step" ca init --deployment-type standalone --name Test --dns 127.0.0.1 --address 127.0.0.1:14001 --provisioner test --password-file "$W/word" >"$W/log" 2>&1
    "$A/step" ca provisioner add acme --type ACME --x509-min-dur 1s --x509-default-dur 77s --x509-max-dur 48h >>"$W/log" 2>&1
    sed -i 's/"authority": {/&"policy": {"x509": {"allow": {"ip": ["127.0.0.0\/8"]}, "deny": {"dns": ["blocked.example"]}}},/' "$C"
    cat >"$W/run" <<SH
#!/bin/sh
sed "s/1m17s/\$1s/" "$C" >"$W/ca.json"
exec "$A/step-ca" --password-file "$W/word" --insecure --acme-tls-port $P "$W/ca.json" >>"$W/log" 2>&1
SH
    try https://127.0.0.1:14001/acme/acme/directory "$STEPPATH/certs/root_ca.crt" yes "$2"
fi
