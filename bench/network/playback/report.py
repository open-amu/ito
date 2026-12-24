"""Classify authenticated range delivery independently of host ticket timing."""

from collections import defaultdict
from math import ceil

from process import LENGTH, require


PATTERNS = ("Cold", "Same", "Cross", "Resident")
SAMPLE = ("ns", "polls", "pending", "jobs", "queue_ns", "read_bytes", "upload_bytes",
          "hits", "misses", "sent", "inspections", "collections")
EVENTS = {
    "download": ("ns", "turns", "overlap", "pending_peak", "written", "read", "queued_peak",
                 "jobs", "queue_ns", "throttles", "throttled_ns"),
    "receiver": ("length", "elapsed_us", "first_us", "prefix_us"),
    "pump": ("turns", "active_ns", "longest_ns", "wall_ns"),
    "measured": ("sent", "hits", "misses", "upload_bytes", "queued_peak", "read_bytes"),
    "paused": ("accepted_ns", "applied_ns", "pending"),
    "closed": (),
}


def numbers(keys, fields):
    require(len(keys) == len(fields), "unexpected field count")
    result = {}
    for key, text in zip(keys, fields):
        require(text.isascii() and text.isdecimal() and len(text) <= 20, "invalid counter")
        value = int(text)
        require(value < 2**64 - 1 and text == str(value), "saturated or noncanonical counter")
        result[key] = value
    return result


def quantile(values, percent):
    require(values and 0 < percent <= 100, "invalid percentile")
    return sorted(values)[ceil(len(values) * percent / 100) - 1]


def goodput(size, ns):
    require(ns > 0, "zero duration")
    return round(size * 1e9 / (ns * 2**20), 3)


class Evidence:
    """At most eight records per rotation plus one unmeasured warmup."""

    def __init__(self, width, mode, rounds):
        self.width = width
        self.sharing = mode == "seed"
        self.rounds = rounds
        self.samples = defaultdict(list)
        self.events = {}
        self.receivers = 0
        self.last_sent = 0

    def sample(self, tag, fields):
        require("download" in self.events and "pump" not in self.events and len(fields) >= 3,
                "sample outside playback")
        iteration, pattern, jump = fields[:3]
        require(pattern in PATTERNS and jump in ("0", "1"), "unknown read pattern")
        seek = jump == "1"
        rows = self.samples[(pattern, seek)]
        require(iteration == str(len(rows)) and len(rows) <= self.rounds
                and (tag == "control") == (not rows), "missing or repeated sample")
        row = numbers(SAMPLE, fields[3:])
        pieces = {"Cross": 2, "Resident": 0}.get(pattern, 1)
        require(row["read_bytes"] == pieces * self.width and row["ns"] and row["polls"],
                "wrong authenticated read size or delay")
        # The host pump may inspect even during a resident borrow. Only
        # actual piece requests can cause collections.
        require(row["collections"] >= pieces if pieces else row["collections"] == 0,
                "wrong playback collection count")
        require(row["pending"] <= 32 and (row["pending"] > 0) == self.sharing,
                "no in-flight upload at measurement")
        require(self.last_sent <= row["sent"] and
                (self.sharing or not any(row[k] for k in ("sent", "hits", "misses", "upload_bytes"))),
                "upload counter mismatch")
        self.last_sent = row["sent"]
        rows.append(row)
        return dict(row, iteration=int(iteration), pattern=pattern, seek=seek)

    def event(self, tag, fields):
        if tag in ("control", "sample"):
            return self.sample(tag, fields)
        require(tag in EVENTS and tag not in self.events, "unexpected or duplicate event")
        row = numbers(EVENTS[tag], fields)
        if tag == "receiver":
            require(self.sharing and row["length"] == LENGTH and
                    0 < row["first_us"] <= row["prefix_us"] <= row["elapsed_us"],
                    "invalid independent receiver")
            self.receivers += 1
            return dict(row, mib_s=goodput(LENGTH, row["elapsed_us"] * 1000))
        self.events[tag] = row
        if tag == "download":
            require(row["written"] == row["read"] == LENGTH and row["turns"]
                    and row["jobs"] and row["queued_peak"] and row["pending_peak"] <= 32
                    and (row["overlap"] > 0) == self.sharing and row["throttled_ns"] <= row["ns"],
                    "download not verified or no competing upload")
            return dict(row, mib_s=goodput(LENGTH, row["ns"]))
        if tag == "pump":
            require(row["turns"] and 0 < row["longest_ns"] <= row["active_ns"] <= row["wall_ns"],
                    "invalid pump interval")
        elif tag == "paused":
            require(0 < row["accepted_ns"] <= row["applied_ns"] and row["pending"] <= 32
                    and (row["pending"] > 0) == self.sharing, "pause without demand")
        elif tag == "measured":
            # Eight whole pieces for the three replacement patterns plus a
            # separate preload. Both subsequent resident borrows read zero.
            expected = LENGTH + (1 + self.rounds) * 9 * self.width
            require(row["read_bytes"] == expected and row["sent"] >= self.last_sent and
                    (row["sent"] > 0) == self.sharing and row["queued_peak"], "missing host IO")
        return row

    def summaries(self):
        require(list(self.events) == ["download", "pump", "measured", "paused", "closed"]
                and self.sharing == (self.receivers > 0), "incomplete trial")
        require(len(self.samples) == 8 and all(len(rows) == self.rounds + 1
                for rows in self.samples.values()), "incomplete sample matrix")
        for (pattern, seek), group in sorted(self.samples.items()):
            rows = group[1:]
            report = dict(pattern=pattern, seek=seek, n=len(rows), verified_bytes=len(rows) * 4096,
                          in_flight=sum(r["pending"] > 0 for r in rows),
                          peak_pending=max(r["pending"] for r in rows))
            for key in ("jobs", "queue_ns", "read_bytes", "upload_bytes", "hits", "misses",
                        "inspections", "collections"):
                report[key] = sum(r[key] for r in rows)
            for percentile in (50, 95, 99):
                report[f"p{percentile}_ns"] = quantile([r["ns"] for r in rows], percentile)
            yield report
