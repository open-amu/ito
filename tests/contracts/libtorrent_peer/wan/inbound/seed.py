"""Supply exactly sixteen known pieces on an isolated Linux link.

The Rust test embeds this file after utp.py. Every address is fixed. The
script validates the same namespace again before creating any connection.
"""

import os
import signal
import socket
import sys

V4 = ("192.168.253.1", "192.168.253.2")
V6 = ("2001:4860:1::1", "2001:4860:1::2")
HASH = bytes.fromhex("f9f4f96a323829e81498cdfd4fd5092a4846725f")
SIZE = 16384


def discover():
    listener = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    listener.bind((V4[1], 0))
    listener.listen(1)
    listener.settimeout(10)
    packet = ("BT-SEARCH * HTTP/1.1\r\nHost: 239.192.152.143:6771\r\n"
              f"Port: {listener.getsockname()[1]}\r\nInfohash: {HASH.hex()}\r\n\r\n")
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
        sender.bind((V4[1], 0))
        sender.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(V4[1]))
        sender.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_TTL, 1)
        sender.sendto(packet.encode("ascii"), ("239.192.152.143", 6771))
    with listener:
        stream, address = listener.accept()
        assert address[0] in V4
        stream.settimeout(10)
        return stream


def connect(mode, port):
    if mode == "local":
        return discover()
    v6, utp = mode.endswith("6"), mode.startswith("utp")
    destination, local = V6 if v6 else V4
    link = socket.socket(socket.AF_INET6 if v6 else socket.AF_INET,
                         socket.SOCK_DGRAM if utp else socket.SOCK_STREAM)
    link.settimeout(10)
    link.bind((local, 0))
    link.connect((destination, port))
    return Utp(link) if utp else link


def receive(stream, size):
    data = bytearray()
    while len(data) < size:
        block = stream.recv(size - len(data))
        assert block
        data.extend(block)
    return bytes(data)


def seed(stream, inbound):
    reserved = bytearray(8)
    if inbound:
        reserved[5] = 0x10
    greeting = b"\x13BitTorrent protocol" + reserved + HASH + b"-ITEST0-abcdefghijkl"
    stream.sendall(greeting)
    reply = receive(stream, 68)
    assert reply[:20] == greeting[:20] and reply[28:48] == HASH
    if inbound:
        # The seed's BEP 10 listening port differs from its ephemeral
        # source port. This must neither kill the connection nor permit a retry.
        assert reply[25] & 0x10
        link = stream.sock if isinstance(stream, Utp) else stream
        advertised = 6881 if link.getsockname()[1] != 6881 else 6882
        extension = f"d1:mde1:pi{advertised}ee".encode("ascii")
        stream.sendall(struct.pack("!IBB", len(extension) + 2, 20, 0) + extension)
    # The driver must report this exact connection before the seed sends
    # its bitfield. A completed download may immediately evict the peer.
    sys.stdout.buffer.write(b"H")
    sys.stdout.buffer.flush()
    assert sys.stdin.buffer.read(1) == b"S"
    stream.sendall(b"\x00\x00\x00\x03\x05\xff\xff\x00\x00\x00\x01\x01")
    wanted = set(range(16))
    while wanted:
        length = int.from_bytes(receive(stream, 4), "big")
        assert length <= 1024
        message = receive(stream, length)
        if message[:1] != b"\x06":
            continue
        piece, offset, size = struct.unpack("!III", message[1:])
        assert offset == 0 and size == SIZE and piece in wanted
        body = b"\x07" + message[1:9] + bytes([65 + piece]) * size
        stream.sendall(struct.pack("!I", len(body)) + body)
        wanted.remove(piece)
    if isinstance(stream, socket.socket):
        # Closing with unread HAVE messages can reset TCP and discard the
        # final block. Send FIN after the payload and drain the opposite half.
        stream.shutdown(socket.SHUT_WR)
        while stream.recv(4096):
            pass


if __name__ == "__main__":
    signal.alarm(30)
    mode, port = sys.argv[1], int(sys.argv[2])
    if (not __debug__ or os.environ.get("ITO_ISOLATED_WAN") != "1"
            or "ITO_WAN_NETEM" in os.environ
            or mode not in {"tcp4", "tcp6", "utp4", "utp6", "local"}
            or not 1024 <= port <= 65535
            or [name for _, name in socket.if_nameindex()] != ["lo"]):
        raise SystemExit("isolated loopback fixture required")
    for family, pair in [(socket.AF_INET, V4), (socket.AF_INET6, V6)]:
        for ip in pair:
            with socket.socket(family, socket.SOCK_DGRAM) as probe:
                probe.bind((ip, 0))
    seed(connect(mode, port), mode != "local")
