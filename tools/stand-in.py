#!/usr/bin/env python3
"""The site with the list of updates and the two places of GitHub, for tools/test-systems.sh:
    stand-in.py FOLDER KIND VERSION SERVER BOARD UPDATE_FILE ANSWER...

It writes `option` into the folder, for `--look-instead`, and its certificate. Each ANSWER is for one try: good, cut, slow, sum, away (to another
site), inside (to an address of the own network) or closed. This is written from what a browser sees at GitHub, and shares nothing with the server.
"""
import hashlib
import json
import pathlib
import socket
import ssl
import subprocess
import sys
import threading
import time

LIST, FILES, STORE = "gluur.github.io", "github.com", "release-assets.githubusercontent.com"
# The machine sees this computer at that address.
HOST = "10.0.2.2"

folder, kind, version, server, board, update = sys.argv[1:7]
folder = pathlib.Path(folder)
answers = sys.argv[7:]
data = pathlib.Path(update).read_bytes()
name = f"gluur-{version}.update"
now = {"answer": "good"}

(folder / "openssl.conf").write_text(
    "[req]\ndistinguished_name=n\nx509_extensions=e\nprompt=no\n[n]\nCN=stand-in\n[e]\nbasicConstraints=critical,CA:FALSE\n"
    f"subjectAltName=DNS:{LIST},DNS:{FILES},DNS:{STORE}\n")
cert, key = folder / "site.pem", folder / "site.key"
subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:secp384r1", "-nodes", "-days", "30",
                "-config", folder / "openssl.conf", "-keyout", key, "-out", cert], check=True, capture_output=True)
(folder / "site.der").write_bytes(ssl.PEM_cert_to_DER_cert(cert.read_text()))


def names():
    while True:
        q, who = udp.recvfrom(512)
        parts, at = [], 12
        while q[at]:
            parts.append(q[at + 1:at + 1 + q[at]].decode())
            at += 1 + q[at]
        asked, is_v4 = ".".join(parts), q[-3] == 1
        print("name", asked, flush=True)
        known = asked in (LIST, FILES, STORE)
        ip = "192.168.7.7" if asked == STORE and now["answer"] == "inside" else HOST
        found = known and is_v4
        head = q[:2] + bytes([0x81, 0x80 if known else 0x83]) + q[4:6] + bytes([0, int(found), 0, 0, 0, 0])
        record = b"\xc0\x0c\0\1\0\1\0\0\0\x3c\0\4" + socket.inet_aton(ip) if found else b""
        udp.sendto(head + q[12:] + record, who)


def one(link):
    with context.wrap_socket(link, server_side=True) as s:
        text = b""
        while not text.endswith(b"\r\n\r\n"):
            part = s.recv(4096)
            if not part:
                return
            text += part
        lines = text.decode().split("\r\n")
        path, host = lines[0].split()[1], next(x[6:] for x in lines if x.startswith("Host: "))
        print("request", host, path, flush=True)
        if host == LIST:
            now["answer"] = answers.pop(0) if answers else "good"
            entry = {"kind": kind, "version": version, "server": server, "boards": [board],
                     "file": {"name": name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}}
            body = json.dumps({"format": 1, "releases": [entry]}).encode()
            s.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(body) + body)
        elif host == FILES:
            good = path == f"/gluur/gluur/releases/download/v{version}/{name}"
            to = "https://example.com/x" if now["answer"] == "away" else f"https://{STORE}/file?sig=1%2B2"
            s.sendall((f"HTTP/1.1 302 Found\r\nLocation: {to}\r\n" if good else "HTTP/1.1 404 Not Found\r\n").encode()
                      + b"Content-Length: 0\r\n\r\n")
        else:
            out = data
            if now["answer"] == "cut":
                out = data[:len(data) // 2]
            if now["answer"] == "sum":
                out = data[:-1] + bytes([data[-1] ^ 1])
            s.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n" % len(data))
            for i in range(0, len(out), 65536):
                s.sendall(out[i:i + 65536])
                if now["answer"] == "slow":
                    time.sleep(0.1)


def serve(link):
    try:
        link.settimeout(60)
        one(link)
    except OSError as e:
        print("ended", e, flush=True)


context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(cert, key)
udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
udp.bind(("127.0.0.1", 0))
tcp = socket.create_server(("127.0.0.1", 0))
threading.Thread(target=names, daemon=True).start()
(folder / "option").write_text(f"{HOST}:{udp.getsockname()[1]},{tcp.getsockname()[1]},/t/site.der,3600000")
while True:
    threading.Thread(target=serve, args=(tcp.accept()[0],), daemon=True).start()
