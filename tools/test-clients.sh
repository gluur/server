#!/bin/bash
# Tries real MCP clients with the simulated board, on the build machine: the SDK of the protocol and Claude Code. They come from npm into $NK/clients,
# which is removed again. Their check of the certificate stays on. Claude Code needs no login for this.
set -e
cd "$(dirname "$0")/.."
. tools/env.sh
C=$NK/clients
NODE=v24.12.0
mkdir -p "$C"
if [ ! -x "$C/node/bin/node" ]; then
    mkdir -p "$C/node"
    curl -fsSL "https://nodejs.org/dist/$NODE/node-$NODE-linux-x64.tar.xz" | tar xJ --strip-components 1 -C "$C/node"
fi
export PATH=$C/node/bin:$PATH HOME=$C/home npm_config_cache=$C/cache
mkdir -p "$HOME"
[ -d "$C/node_modules/@modelcontextprotocol/sdk" ] || (cd "$C" && npm install --silent --no-fund --no-audit @modelcontextprotocol/sdk @anthropic-ai/claude-code)
cargo build -q -p gluur
STATE=$(mktemp -d)
NAME=$(hostname)
# The name of the machine is in the certificate, and it leads to this address.
ADDRESS=$(getent ahostsv4 "$NAME" | head -1 | cut -d' ' -f1)
"$CARGO_TARGET_DIR/debug/gluur" run --board sim --listen "$ADDRESS:8449" --state "$STATE" >"$STATE/log" 2>&1 &
SERVER=$!
trap 'kill $SERVER; rm -rf "$STATE" "$NK/clients"' EXIT
for _ in $(seq 100); do grep -q "web: there is no user" "$STATE/log" && break; sleep 0.1; done
URL=https://$NAME:8449
openssl s_client -connect "$ADDRESS:8449" </dev/null 2>/dev/null | openssl x509 >"$STATE/gluur.pem"
export NODE_EXTRA_CA_CERTS=$STATE/gluur.pem
post() { curl -sS --cacert "$STATE/gluur.pem" -b "$STATE/jar" -c "$STATE/jar" -H "Origin: $URL" -H 'Content-Type: application/json' -d "$2" "$URL$1"; }
post /api/setup '{"password":"only for this test"}' >/dev/null
post /api/mcp '{"on":true,"password":"only for this test"}' >/dev/null
TOKEN=$(post /api/tokens '{"name":"test","days":1,"password":"only for this test"}' | cut -d'"' -f4)

cat >"$C/try.mjs" <<'J'
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
const [url, token] = process.argv.slice(2);
const c = new Client({ name: "try", version: "1" });
await c.connect(new StreamableHTTPClientTransport(new URL(url), { requestInit: { headers: { Authorization: `Bearer ${token}` } } }));
const { tools } = await c.listTools();
await c.callTool({ name: "type_text", arguments: { text: "hello" } });
const { content } = await c.callTool({ name: "screenshot", arguments: { wait_ms: 200 } });
const good = tools.length === 15 && content[0].type === "image" && Buffer.from(content[0].data, "base64")[0] === 0xff;
console.log(good ? "ok    the SDK" : "FAIL  the SDK", tools.length, content[1].text);
await c.close();
J
node "$C/try.mjs" "$URL/mcp" "$TOKEN"
cd "$C"
CLAUDE=$C/node_modules/.bin/claude
"$CLAUDE" --version
"$CLAUDE" mcp remove gluur >/dev/null 2>&1 || true
"$CLAUDE" mcp add --transport http gluur "$URL/mcp" --header "Authorization: Bearer $TOKEN" >/dev/null
"$CLAUDE" mcp list 2>&1 | tee "$STATE/list"
grep -q "Connected" "$STATE/list" && echo "ok    Claude Code" || echo "FAIL  Claude Code"
"$CLAUDE" mcp remove gluur >/dev/null
echo "--- log"; grep -v "^start" "$STATE/log" | tail -8
du -sh "$C"
