"""An isolated HTTPS tracker checks the bytes crossing the TLS boundary."""

import os
from pathlib import Path
import re
import select
import socket
import ssl
import subprocess
import tempfile

from sources import ROOT, require
from wan_certificates import issue
from wan_isolation import ADDRESS, verify_target


TEST = "wan::tls::platform_trust_binds_the_sealed_announce_to_its_origin"
LISTENER = "wan::managed::listening::a_private_listener_only_advertises_to_the_current_site"
CERTIFICATE_FAILURES = ("wrong_host", "expired", "unknown_ca")
MANAGED = ("managed", "managed_redirect", "managed_oversize", "managed_filtered")
CASES = ("trusted", "private", "private_reconnect", "private_listener", "switch", *MANAGED,
         *CERTIFICATE_FAILURES, "redirect", "downgrade")
ORIGIN = "tracker.invalid"


def answer(peer: ssl.SSLSocket, port: int, sink: int, case: str) -> None:
    """Only the selected credential may reach this origin."""
    data = bytearray()
    while b"\r\n\r\n" not in data:
        chunk = peer.recv(2048)
        require(chunk and len(data) + len(chunk) <= 8192, "incomplete or oversized TLS announce")
        data.extend(chunk)
    credential = b"secondary" if case == "fallback" else b"synthetic%2Fsealed"
    match = re.match(rb"GET /announce\?passkey=" + credential + rb"&fixture=([0-9]{1,5})&info_hash=", data)
    require(match is not None and data.count(b"passkey=") == 1 and b"unrelated" not in data,
            "incorrect credential or request target at TLS origin")
    require(f"\r\nHost: {ORIGIN}:{port}\r\n".encode() in data, "TLS authority changed")
    if case == "failure":
        require(b"&event=" not in data, "expected an update on the current site")
    else:
        require(b"&event=started HTTP/1.1\r\n" in data, "missing TLS start event")
    private = case in ("private", "private_reconnect", "private_listener", "before_private",
                       "switch", "failure", "fallback", *MANAGED)
    digest = ("3f04505adca01d654febeae2a46dffc4cf1ab325" if private else
              "f9f4f96a323829e81498cdfd4fd5092a4846725f")
    escaped = b"".join(b"%%%02X" % byte for byte in bytes.fromhex(digest))
    require(data[match.end():].startswith(escaped + b"&peer_id="), "unexpected swarm identity")
    if case == "private_listener":
        # The fixture field comes from the test's independent port allocation.
        line = data.split(b"\r\n", 1)[0]
        require(1024 <= int(match[1]) <= 65535 and line.count(b"&port=") == 1
                and b"&port=" + match[1] + b"&uploaded=" in line, "incorrect listener port")
        body = b"d8:intervali1800e5:peers0:e"
        status = "200 OK"
    elif case in ("before", "before_private"):
        body = b"d8:intervali30e5:peers0:e"
        status = "200 OK"
    elif case in ("failure", "managed"):
        body = b""
        status = "503 Unavailable"
    elif case == "managed_oversize":
        peer.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 65537\r\nConnection: close\r\n\r\n")
        return
    elif case in ("trusted", "private", "private_reconnect", "switch", "fallback"):
        seed = int(match[1])
        require(1024 <= seed <= 65535, "unexpected isolated seed port")
        candidate = socket.inet_aton(ADDRESS) + seed.to_bytes(2, "big")
        timing = (b"d8:intervali1800e12:min intervali1800e" if case == "private_reconnect"
                  else b"d8:intervali30e")
        body = timing + b"5:peers6:" + candidate + b"e"
        status = "200 OK"
    else:
        scheme = "http" if case == "downgrade" else "https"
        status = f"307 Temporary Redirect\r\nLocation: {scheme}://other.invalid:{sink}/announce"
        body = b""
    headers = f"HTTP/1.1 {status}\r\nContent-Length: {len(body)}\r\nConnection: close\r\n\r\n"
    peer.sendall(headers.encode() + body)


def serve(root: Path, origin: socket.socket, sink: socket.socket, case: str) -> None:
    """Certificate failures must terminate the connection before HTTP."""
    leaf = case if case in ("wrong_host", "expired") else "valid"
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(root / f"{leaf}.pem", root / "leaf.key")
    context.set_alpn_protocols(["http/1.1"])
    names = []
    context.sni_callback = lambda _sock, name, _server: names.append(name)
    expect_refusal = case in CERTIFICATE_FAILURES
    origin.settimeout(12)
    client, _ = origin.accept()
    with client:
        client.settimeout(6)
        with context.wrap_socket(client, server_side=True, do_handshake_on_connect=False) as wire:
            try:
                wire.do_handshake()
            except ssl.SSLError:
                require(expect_refusal, "unexpected TLS handshake failure")
            else:
                require(not expect_refusal, "unauthorized TLS handshake completed")
            # TLS 1.3 permits one HelloRetryRequest on this same connection.
            # OpenSSL may report SNI for both ClientHellos. A refused handshake
            # does not expose a negotiated version through SSLSocket.version().
            retry_allowed = expect_refusal or wire.version() == "TLSv1.3"
            require(names == [ORIGIN] or (retry_allowed and names == [ORIGIN, ORIGIN]),
                    f"missing or unexpected TLS server name ({case}, {len(names)} callbacks)")
            if expect_refusal:
                return
            require(wire.selected_alpn_protocol() == "http/1.1", "unexpected TLS protocol")
            answer(wire, origin.getsockname()[1], sink.getsockname()[1], case)


def check(binary: Path, root: Path, case: str) -> None:
    """Scope the temporary CA to one child, avoiding platform verifier caches."""
    ca = "unrelated" if case == "unknown_ca" else "issuer"
    with socket.create_server((ADDRESS, 0)) as origin, socket.create_server((ADDRESS, 0)) as sink:
        env = os.environ.copy()
        for key in ("SSL_CERT_DIR", "SSLKEYLOGFILE", "ITO_WAN_NETEM"):
            env.pop(key, None)
        env.update(ITO_ISOLATED_WAN="1", ITO_WAN_TLS_CASE=case,
                   ITO_WAN_TLS_SECOND=str(sink.getsockname()[1]),
                   ITO_WAN_TLS_PORT=str(origin.getsockname()[1]), SSL_CERT_FILE=str(root / f"{ca}.pem"))
        test = LISTENER if case == "private_listener" else TEST
        gate = subprocess.PIPE if case == "private_listener" else subprocess.DEVNULL
        with subprocess.Popen([str(binary), "--exact", test, "--quiet"], cwd=ROOT / "tests",
                              env=env, umask=0o077, stdin=gate,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as client:
            try:
                if case in ("trusted", "private", "wrong_host"):
                    serve(root, origin, sink, "before_private" if case == "private" else "before")
                if case == "private_reconnect":
                    # One initial announcement per independent pause, switch and limit test.
                    for _ in range(3):
                        serve(root, origin, sink, case)
                elif case != "managed_filtered":
                    serve(root, origin, sink, case)
                if case == "private_listener":
                    # Allow the incoming peer only after the station has
                    # checked the request and returned an empty peer list.
                    client.stdin.write(b"A")
                    client.stdin.flush()
                if case == "switch":
                    serve(root, origin, sink, "failure")
                if case == "switch" or case in MANAGED:
                    serve(root, sink, origin, "fallback")
                require(client.wait(timeout=75) == 0, f"isolated HTTPS check failed ({case})")
            finally:
                if client.poll() is None:
                    client.kill()
                    client.wait()
        # Even an attempted extra TCP connection is a failure. Do not
        # wait for an HTTP request that might follow the redirect.
        require(not select.select([origin, sink], [], [], 0)[0], "HTTPS retried or crossed origins")


def exercise(binary: Path) -> dict:
    """No host network, DNS, system root installation or archived credentials."""
    verify_target()
    with tempfile.TemporaryDirectory(prefix="ito-tls-") as folder:
        root = Path(folder).resolve()
        issue(root)
        for case in CASES:
            check(binary, root, case)
    verify_target()
    return {case: "passed" for case in CASES}
