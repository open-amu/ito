"""Only these profiles are admissible in the disposable Linux guest."""

import re
from typing import NamedTuple


class Link(NamedTuple):
    delay_ms: int
    jitter_ms: int
    loss_ppm: int
    forward_mbit: int
    reverse_mbit: int


SCENARIOS = {
    "plain": Link(0, 0, 0, 0, 0),
    "rate": Link(0, 0, 0, 10, 10),
    "latency": Link(10, 2, 0, 10, 10),
    "long_rtt": Link(40, 4, 0, 10, 10),
    "loss": Link(0, 0, 1000, 10, 10),
    "netem": Link(10, 2, 1000, 10, 10),
    "asymmetric": Link(10, 2, 1000, 10, 2),
}
MIB = 1 << 20
GIB = 1 << 30


def require(condition):
    if not condition:
        raise ValueError("invalid isolated WAN evidence")


class Request(NamedTuple):
    revision: str
    scenario: str
    mode: str
    piece_bytes: int
    peers: int
    smoke: bool
    playback: str = ""

    def validate(self):
        require(re.fullmatch("[0-9a-f]{40}", self.revision))
        require(self.scenario in SCENARIOS and type(self.smoke) is bool)
        require(self.mode in ("bare", "managed", "ceiling", "restart"))
        require(type(self.peers) is int and self.peers in (1, 4))
        require(type(self.piece_bytes) is int)
        require(self.playback in ("", "v1", "v2", "hybrid"))
        if self.playback:
            require(self.mode in ("bare", "managed") and self.peers == 1)
            require(self.scenario != "plain" and self.piece_bytes in (16384, MIB, 4 * MIB))
        elif self.mode == "restart":
            require(self.scenario == "netem" and self.peers == 1 and self.piece_bytes == 16384)
        else:
            require(self.piece_bytes in (MIB, 4 * MIB))
        return self

    @property
    def link(self):
        return SCENARIOS[self.scenario]

    @property
    def length(self):
        if self.playback:
            return 64 * MIB
        # The disabled-disk receiver can exhaust 8 GiB even in ten seconds.
        if self.scenario == "plain" and self.mode == "ceiling":
            return 64 * GIB
        return 8 * GIB if self.smoke else 64 * GIB

    @property
    def warmup(self):
        return 2 if self.smoke else 60

    @property
    def seconds(self):
        return 10 if self.smoke else 660

    def arguments(self):
        self.validate()
        return [self.revision, self.scenario, self.mode, str(self.piece_bytes),
                str(self.peers), str(int(self.smoke)), self.playback or "off"]


def parse(arguments):
    revision, scenario, mode, piece, peers, smoke, playback = arguments
    require(smoke in ("0", "1") and playback)
    return Request(revision, scenario, mode, int(piece), int(peers), smoke == "1",
                   "" if playback == "off" else playback).validate()
