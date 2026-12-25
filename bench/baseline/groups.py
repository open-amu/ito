"""Expand explicit, reproducible workloads. Never infer a host or group from a filename."""

from dataclasses import dataclass, replace
from itertools import product

from bench.baseline.budget import GIB, RATE_LIMIT

MIB = 1 << 20
WIDTHS = (MIB, 4 * MIB)


@dataclass(frozen=True)
class Group:
    name: str
    bench: str
    mode: str
    width: int = 0
    cache: str = "none"
    peers: int = 1
    chunk: int = 0
    retain: int = 0
    interrupt: str = ""
    records: int = 0
    hours: int = 2
    pump: bool = True
    smoke: bool = False
    seconds: int = 75
    warmup: int = 15

    @property
    def length(self):
        if self.smoke and self.bench == "contention":
            return 256 * MIB
        if self.smoke:
            return 4 * GIB if self.mode == "download" else 256 * MIB
        if self.name == "calibration":
            return 384 * GIB
        if self.mode == "seed":
            return GIB
        return 64 * GIB

    @property
    def seed_limits(self):
        """Only the formal seed window needs extra upload headroom during scoring."""
        if self.bench == "throughput" and self.mode == "seed" and not self.smoke:
            return RATE_LIMIT, GIB
        return None

    @property
    def target_ceiling(self):
        limits = self.seed_limits
        return limits[1] if limits else RATE_LIMIT

    def source_probe(self):
        """The unthrottled sink can finish a short fixture before the first sample."""
        if self.bench != "throughput" or self.name == "calibration":
            raise ValueError("no source probe for this group")
        return replace(self, mode="download", cache="none", smoke=False,
                       peers=1 if self.mode == "seed" else self.peers,
                       seconds=3 if self.smoke else 10, warmup=0 if self.smoke else 2)

    def paths(self, compare):
        if self.bench in ("throughput", "playback"):
            pair = ("chunk", "window") if self.chunk else ("bare", "managed")
            return pair + ("reference",) if compare else pair
        return ("reference", "managed") if compare else ("managed",)

    def peak(self, rate=RATE_LIMIT):
        """Plan one path. Setup downloads and final verification both count."""
        if self.name == "calibration":
            # Cap the run at two thirds of the 200 GB volume. The short
            # window sets a lower limit based on the observed rate.
            return 130_000_000_000
        if self.bench == "throughput" and self.mode == "seed":
            return 2 * self.length
        if self.bench in ("throughput", "contention"):
            return min(self.length, self.seconds * rate)
        if self.bench == "playback":
            return 192 * MIB
        if self.bench == "recheck":
            return 256 * MIB
        if self.bench == "seeding":
            return 4 * GIB
        if self.bench in ("isolation", "control"):
            return 8 * GIB
        raise ValueError("unknown benchmark")


def catalog():
    for width, peers, cache in product(WIDTHS, (1, 4), ("none", "cold", "hot")):
        mode = "download" if cache == "none" else "seed"
        label = f"{mode}-{width // MIB}m-{peers}" + ("" if cache == "none" else "-" + cache)
        yield Group(label, "throughput", mode, width, cache, peers)
    for mode in ("fake", "real", "trimmed", "retained"):
        yield Group("control-" + mode, "control", mode)
    for width, protocol, cache in product((16384, *WIDTHS), ("v1", "v2", "hybrid"), ("hot", "cold")):
        label = f"{protocol}-{width // 1024}k-{cache}"
        yield Group("play-" + label, "playback", protocol, width, cache)
        for size in (64, 128, 256):
            yield Group(f"read-{label}-{size}k", "playback", protocol, width, cache, chunk=size * 1024)
    for records in (100, 1000):
        yield Group(f"seeders-{records}", "seeding", "long", records=records)
    for mode in ("disk", "disconnect", "import"):
        yield Group("fault-" + mode, "isolation", mode)
    for width, mode, percent in product(WIDTHS, ("pump", "owner"), (0, 25, 75)):
        label = f"recheck-{width // MIB}m-{mode}-{percent}"
        yield Group(label, "recheck", mode, width, retain=percent)
        if percent:
            for phase in ("stage", "reset", "recheck"):
                yield Group(label + "-" + phase, "recheck", mode, width, retain=percent,
                            interrupt=phase)
    for width, mode, pump in product(WIDTHS, ("download", "duplex", "playback", "control"),
                                     (False, True)):
        label = f"load-{width // MIB}m-{mode}-" + ("pump" if pump else "owner")
        yield Group(label, "contention", mode, width, pump=pump)


CALIBRATION = Group("calibration", "throughput", "download", 4 * MIB, seconds=660)
GROUPS = {group.name: group for group in catalog()}
