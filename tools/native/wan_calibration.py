"""Measure round trips, packet loss and delivery rate on the isolated netem link."""

import socket
import statistics
import time

from sources import require
from wan_isolation import ADDRESS, verify_target


NETEM = "delay 10ms 2ms loss 0.1% rate 10mbit"
SEED = 104729
PACKETS = 16384


def latencies(channel: socket.socket) -> list[float]:
    values = []
    for index in range(32):
        token = bytes([index])
        start = time.monotonic()
        try:
            for _ in range(2):
                channel.send(token)
                require(channel.recv(16) == token, "incorrect netem echo")
            values.append((time.monotonic() - start) * 1000)
        except socket.timeout:
            continue
    return values


def loss(channel: socket.socket) -> float:
    # The offered load stays below the rate limit. Use a large sample
    # because an individual UDP handshake should not depend on chance.
    count = PACKETS
    sent = 0
    received = set()
    channel.setblocking(False)
    start = time.monotonic()
    drained = None
    while drained is None or time.monotonic() < drained:
        now = time.monotonic()
        if sent < count and now - start >= sent / 6000:
            for _ in range(16):
                channel.send(sent.to_bytes(4, "big"))
                sent += 1
            if sent == count:
                drained = time.monotonic() + 0.25
        try:
            while True:
                received.add(int.from_bytes(channel.recv(16), "big"))
        except BlockingIOError:
            time.sleep(0.0005)
    return 100 * (count - len(received)) / count


def throughput(channel: socket.socket) -> float:
    packet = bytes(1200)
    channel.settimeout(0.25)
    start = time.monotonic()
    for _ in range(512):
        channel.send(packet)
    received = 0
    end = start
    try:
        while received < 512:
            require(channel.recv(1500) == packet, "incorrect netem bulk payload")
            end = time.monotonic()
            received += 1
    except socket.timeout:
        pass
    require(received >= 480, "unexpected bulk packet loss")
    return received * 8 * len(packet) / (end - start) / 1_000_000


def calibrate(evidence: dict) -> None:
    verify_target()
    results = []
    for measure in (latencies, loss, throughput):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as channel:
            channel.settimeout(0.25)
            channel.bind((ADDRESS, 0))
            channel.connect(channel.getsockname())
            results.append(measure(channel))
    samples, dropped, rate = results
    evidence.update(rtt_us=[round(ms * 1000) for ms in samples],
                    sent_datagrams=PACKETS, loss_percent=dropped, rate_mbit_s=round(rate, 6))
    require(len(samples) >= 28, "insufficient round trips")
    median = statistics.median(samples)
    print(f"netem: RTT median={median:.2f}ms loss={dropped:.3f}% rate={rate:.2f}Mbit/s",
          flush=True)
    require(14 <= median < 100 and 0 < dropped < 1 and 3 < rate < 15,
            "expected 10±2ms per direction, 0.1% loss, 10Mbit/s")
