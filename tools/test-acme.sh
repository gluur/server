#!/bin/bash
# Gets certificates from two real ACME servers, Pebble and step-ca, on this computer only:
#   tools/test-acme.sh
# The programs `pebble`, `step` and `step-ca` must be in $NK/acme already. This downloads nothing. One that is not there is left out, and then the
# result is not a pass.
set -euo pipefail
cd "$(dirname "$0")/.."
. tools/env.sh
A=$NK/acme
W=$(mktemp -d)
server=
stop() { [ -z "$server" ] || { kill "$server" && wait "$server"; } 2>/dev/null || true; server=; }
trap 'stop; rm -rf "$W"' EXIT
missing=0
# The device listens here, and the servers look for the proof at this port instead of 443.
P=14443

# try NAME ADDRESS ROOT
try() {
    for _ in $(seq 50); do
        curl -s -o "$W/answer" --cacert "$3" "$2" && break
        sleep 0.2
    done
    echo "== $1"
    if ! GLUUR_ACME=$2 GLUUR_ACME_ROOT=$3 GLUUR_ACME_PORT=$P cargo test --offline -q -p gluur --test acme -- --ignored a_real_server; then
        tail -n 40 "$W/log"
        exit 1
    fi
    stop
}

if [ -x "$A/pebble" ]; then
    # A root, and a certificate for the server itself.
    openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -days 2 -subj "/CN=test root" -keyout "$W/root.key" -out "$W/root.pem" 2>/dev/null
    openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-384 -nodes -subj "/CN=test" -keyout "$W/own.key" -out "$W/own.csr" 2>/dev/null
    printf 'subjectAltName=IP:127.0.0.1\nbasicConstraints=CA:FALSE\n' >"$W/ext"
    openssl x509 -req -in "$W/own.csr" -CA "$W/root.pem" -CAkey "$W/root.key" -CAcreateserial -days 2 -extfile "$W/ext" -out "$W/own.pem" 2>/dev/null
    cat >"$W/pebble.json" <<JSON
{ "pebble": { "listenAddress": "127.0.0.1:14000", "managementListenAddress": "127.0.0.1:15000", "certificate": "$W/own.pem", "privateKey": "$W/own.key",
  "httpPort": 14080, "tlsPort": $P, "ocspResponderURL": "", "externalAccountBindingRequired": false } }
JSON
    PEBBLE_VA_NOSLEEP=1 "$A/pebble" -config "$W/pebble.json" >"$W/log" 2>&1 &
    server=$!
    try Pebble https://127.0.0.1:14000/dir "$W/root.pem"
else
    echo "Pebble is not there"
    missing=1
fi

if [ -x "$A/step" ] && [ -x "$A/step-ca" ]; then
    export STEPPATH=$W/step
    openssl rand -hex 20 >"$W/word"
    "$A/step" ca init --deployment-type standalone --name Test --dns 127.0.0.1 --address 127.0.0.1:14001 --provisioner test --password-file "$W/word" >"$W/log" 2>&1
    "$A/step" ca provisioner add acme --type ACME >>"$W/log" 2>&1
    "$A/step-ca" --password-file "$W/word" --acme-tls-port "$P" "$STEPPATH/config/ca.json" >>"$W/log" 2>&1 &
    server=$!
    try step-ca https://127.0.0.1:14001/acme/acme/directory "$STEPPATH/certs/root_ca.crt"
else
    echo "step-ca is not there"
    missing=1
fi
[ "$missing" = 0 ] && echo "result: PASS"
