"""Measure each file in its own Linux process. Seed and receiver are external."""

import hashlib
import json
import os
from pathlib import Path
import socket
import struct
import sys
import tempfile
import time

from check import measured, message, require, send
from download import ROOT, endpoint
import paced
from piece_peer import BLOCK, deliver, handshake, receive_upload
import workload
from bench.baseline import rusage


# The managed client polls completion every 100 ms. Use enough payload
# for multiple polls and retain the last-send timestamp independently.
CONTROL_BYTES = 128 << 20


def cases(control):
    if control:
        return [("v1", 1 << 20), ("v1", 4 << 20)]
    return [(kind, mib << 20) for kind in ("v1", "v2", "hybrid") for mib in (4, 8, 16, 32, 128)]


def trials(control):
    for size in ((CONTROL_BYTES, paced.SUSTAINED) if control else (None,)):
        for kind, width in cases(control):
            yield kind, width, size or 2 * width


def metainfo(kind, width):
    require(kind in ("v1", "v2", "hybrid") and width >= BLOCK and not width & (width - 1),
            "invalid torrent geometry")
    roots = hashes = b""
    for index in range(2):
        digest = hashlib.sha1()
        layer = []
        for offset in range(index * width, (index + 1) * width, BLOCK):
            block = paced._block(offset)
            digest.update(block)
            layer.append(hashlib.sha256(block).digest())
        hashes += digest.digest()
        while len(layer) > 1:
            layer = [hashlib.sha256(left + right).digest() for left, right in zip(layer[::2], layer[1::2])]
        roots += layer[0]
    root = hashlib.sha256(roots).digest()
    length = f"6:lengthi{2 * width}e".encode()
    info = b"d"
    layers = b""
    if kind != "v1":
        info += b"9:file treed1:xd0:d" + length + b"11:pieces root32:" + root + b"eee"
        layers = b"12:piece layersd32:" + root + b"64:" + roots + b"e"
    if kind != "v2":
        info += length
    if kind != "v1":
        info += b"12:meta versioni2e"
    info += f"4:name1:x12:piece lengthi{width}e".encode()
    if kind != "v2":
        info += b"6:pieces40:" + hashes
    info += b"e"
    topic = (hashlib.sha256 if kind == "v2" else hashlib.sha1)(info).digest()[:20]
    return b"d4:info" + info + layers + b"e", topic


def barrier(child, name):
    fields = message(child, time.monotonic() + 45).split()
    require(len(fields) == 2 and fields[0] == name and fields[1].isdigit(), "invalid barrier")
    return int(fields[1])


def download(child, seed, stream, width, length):
    count = length // width
    seed.sendall(struct.pack("!IB", 1 + count // 8, 5) + b"\xff" * (count // 8) + struct.pack("!IB", 1, 1))
    started = deliver(stream, seed.sendall, width, range(count))
    sent = time.monotonic_ns() - started
    require(barrier(child, b"verified") == 0, "missing completion")
    elapsed = time.monotonic_ns() - started
    send(child, b"next\n")
    require(0 < sent <= elapsed, "invalid transfer clock")
    return dict(download_ns=elapsed, bytes_s=length * 10**9 / elapsed, sent_ns=sent)


def play(child, seed, stream, width, peer, topic, listener):
    receiver, _ = listener.accept()
    with receiver, receiver.makefile("rb") as reader:
        receiver.settimeout(15)
        handshake(reader, receiver.sendall, topic, peer, receiver=True)
        require(barrier(child, b"armed") == 0, "reader not ready")
        send(child, b"next\n")
        require(message(child, time.monotonic() + 45) == b"started", "missing read start")
        seed.sendall(struct.pack("!IBBIB", 2, 5, 0x80, 1, 1))
        deliver(stream, seed.sendall, width, range(1))
        first = barrier(child, b"played")
        require(first > 0, "missing first frame time")
        receive_upload(reader, receiver.sendall, width)
        send(child, b"next\n")
        require(barrier(child, b"uploaded") == 0, "missing partial upload")
        send(child, b"next\n")
        seed.sendall(struct.pack("!IBI", 5, 4, 1))
        deliver(stream, seed.sendall, width, range(1, 2))
        require(barrier(child, b"complete") == 0, "missing full playback")
        send(child, b"next\n")
        checked = barrier(child, b"rechecked")
        require(checked > 0, "missing reopen and recheck")
        send(child, b"next\n")
        return dict(first_frame_ns=first, uploaded_bytes=BLOCK, reopen_recheck_ns=checked)


def trial(bench, address, kind, width, control, length):
    with tempfile.TemporaryDirectory(prefix="ito-pieces-") as directory, \
            measured(bench, Path(directory) / "client") as child, \
            endpoint(address) as tracker, endpoint(address) as source, endpoint(address) as sink:
        work = Path(directory) / "client"
        path = work / "sample.torrent"
        if control:
            topic = paced.torrent(path, width, length=length)
            mode, extra = "managed", ""
        else:
            data, topic = metainfo(kind, width)
            path.write_bytes(data)
            mode, extra = "pieces", f"{width}\n"
        send(child, f"{mode}\n{tracker.getsockname()[1]}\n{extra}".encode())
        port = None if control else sink.getsockname()[1]
        peer = workload.announce(tracker, source.getsockname()[1], topic, receiver=port)
        seed, _ = source.accept()
        with seed, seed.makefile("rb") as stream:
            seed.settimeout(15)
            seed.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            handshake(stream, seed.sendall, topic, peer, receiver=False)
            if control:
                row = download(child, seed, stream, width, length)
            else:
                row = play(child, seed, stream, width, peer, topic, sink)
            cpu_ns, peak = rusage.wait(child, seconds=45)
            require(peak > 0 and not child.stdout.read(1), "incomplete or extra measurements")
        with workload.payload(work, length, managed=True).open("rb") as output:
            for offset in range(0, length, BLOCK):
                require(output.read(BLOCK) == paced._block(offset), "incorrect completed file")
            require(not output.read(1), "extra payload")
        return dict(bytes=length, cpu_ns=cpu_ns, peak_rss_kib=peak, **row)


def compare(bench, control):
    sys.path.append(str(ROOT / "tools/native"))
    from wan_isolation import ADDRESS, verify_target
    verify_target()
    os.environ["ITO_ISOLATED_WAN"] = "1"
    for kind, width, length in trials(control):
        case = dict(format=kind, piece_bytes=width, control=control, diagnostic_only=True)
        try:
            result = trial(bench, ADDRESS, kind, width, control, length)
            verify_target()
        except Exception:
            print(json.dumps(dict(**case, valid=False)), flush=True)
            raise
        print(json.dumps(dict(**case, **result, valid=True)), flush=True)
