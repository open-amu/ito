"""Reject protocol drift, host data, partial windows and uncalibrated links offline."""

import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from bench.network.throughput.channel import COUNTERS
from bench.network.wan import bundle, check, validation
from bench.network.wan.scenario import GIB, MIB, Request, SCENARIOS, parse

IMAGE = "sha256:" + "ba" * 32
REVISION = "ef" * 20


def scenario(name="netem", mode="managed", smoke=True):
    restart = mode == "restart"
    return Request(REVISION, name, mode, 16384 if restart else MIB, 1 if restart else 4, smoke)


def reply(request):
    profile = request.link
    evidence = dict(vm=1, smoke=int(request.smoke), kernel=[6, 1, 0],
                    binary_digest=[[1] * 32 for _ in bundle.PROGRAMS], seed=0,
                    rtt_us=[2000 * profile.delay_ms] * 32, rate_kbps=profile.forward_mbit * 1000,
                    reverse_rate_kbps=2000 if request.scenario == "asymmetric" else 0,
                    delay_us=profile.delay_ms * 1000, jitter_us=profile.jitter_ms * 1000,
                    loss_ppm=profile.loss_ppm)
    if request.mode == "restart":
        for phase, length in validation.FAULT.items():
            evidence[phase + "_bytes"] = length
            evidence[phase + "_us"] = 10
        return evidence
    rows = []
    for second in range(request.seconds + 1):
        row = dict(second=second, elapsed_ns=second * 10**9, accepted_bytes=second * MIB,
                   upload_bytes=0, sample_ns=0, write_lag_bytes=0, connected=request.peers)
        if request.mode == "managed":
            row.update(dict.fromkeys(COUNTERS, 0), batches=[0] * 65)
        rows.append(row)
    return dict(evidence, timeline=rows, length=request.length, piece_bytes=request.piece_bytes,
                write_lag_bytes=0, upload_bytes=0, source_count=request.peers,
                plaintext_peers=request.peers, seed_passes=0, cpu_ns=1, source_cpu_ns=1,
                peak_rss_bytes=1, logical_writes=1, disk_writes=1, total_cpu_ns=2, exiting_cpu_ns=2)


def observe(request, content):
    with patch.object(check.docker, "capture", return_value=content):
        return check.execute(IMAGE, *request)


class Evidence(unittest.TestCase):
    def test_modes_are_exactly_typed_and_cannot_select_an_address(self):
        for name in SCENARIOS:
            for mode in ("bare", "managed", "ceiling"):
                job = scenario(name, mode)
                self.assertEqual(parse(job.arguments()), job)
                observed = observe(job, json.dumps(reply(job)).encode())
                self.assertLessEqual(set(observed), check.FIELDS)
                self.assertEqual(observed["accepted_bytes"], 8 * MIB)
                self.assertEqual(observed["goodput_bytes_per_second"], MIB)
                self.assertEqual(observed["image_digest"], [0xba] * 32)
                self.assertEqual(observed["revision_digest"], [0xef] * 20)
        for key, bad in (("scenario", "remote"), ("mode", "seed"), ("peers", True),
                         ("piece_bytes", 16384), ("revision", "main"), ("smoke", 0)):
            with self.assertRaises(ValueError):
                scenario()._replace(**{key: bad}).arguments()

    def test_full_window_excludes_the_first_sixty_seconds(self):
        job = scenario(smoke=False)
        data = reply(job)
        for row in data["timeline"][:60]:
            row["accepted_bytes"] = 0
        result = observe(job, json.dumps(data).encode())
        self.assertEqual(result["accepted_bytes"], 600 * MIB)
        self.assertEqual(result["elapsed_ns"], 600 * 10**9)
        with self.assertRaises(ValueError):
            observe(job, json.dumps(reply(scenario())).encode())

    def test_no_fabricated_or_ambiguous_attributes(self):
        job = scenario()
        good = json.dumps(reply(job)).encode()
        for raw in (b"", good + b"\n{}", b'{"vm":1,' + good[1:], b"null",
                    b'{"extra":1,' + good[1:], good.replace(b'"vm": 1', b'"vm": true'),
                    good.replace(b'"kernel": [6', b'"kernel": ["name"'), good + b" " * (4 << 20)):
            with self.assertRaises(ValueError):
                observe(job, raw)

    def test_uncapped_source_has_enough_metadata_to_exceed_eight_gib(self):
        self.assertEqual(scenario("plain", "ceiling").length, 64 * GIB)
        self.assertEqual(scenario("netem", "ceiling").length, 8 * GIB)
        self.assertEqual(scenario("netem", "ceiling", False).length, 64 * GIB)

    def test_linux_tick_totals_are_checked_against_wait4_for_full_windows(self):
        job = scenario("netem", "bare", smoke=False)
        data = dict(reply(job), total_cpu_ns=100, exiting_cpu_ns=98)
        validation.derive(data, job)
        with self.assertRaises(ValueError):
            validation.derive(dict(data, exiting_cpu_ns=97), job)

    def test_one_percent_observer_cost_is_inclusive(self):
        job = scenario()
        data = reply(job)
        data["timeline"][-1]["sample_ns"] = 80_000_000
        self.assertEqual(validation.derive(data, job)["sample_ns"], 80_000_000)
        data["timeline"][-1]["sample_ns"] += 1
        with self.assertRaises(ValueError):
            validation.derive(data, job)

    def test_no_early_exhaustion_gaps_or_wrong_thread_count(self):
        job = scenario()
        for key, bad in (("accepted_bytes", job.length), ("accepted_bytes", 0),
                         ("second", job.seconds + 1), ("batches", [0] * 64),
                         ("connected", 5), ("elapsed_ns", 8 * 10**9), ("upload_bytes", 1)):
            data = reply(job)
            data["timeline"][-1][key] = bad
            with self.assertRaises(ValueError):
                validation.derive(data, job)

    def test_exact_e4_tolerances_and_bidirectional_shapes(self):
        job = scenario("asymmetric")
        for key, bad in (("loss_ppm", 0), ("loss_ppm", 10_000), ("rate_kbps", 3000),
                         ("rate_kbps", 15_000), ("rtt_us", [13_999] * 32),
                         ("rtt_us", [15_000] * 27), ("rtt_us", [100_000] * 32),
                         ("reverse_rate_kbps", 600), ("reverse_rate_kbps", 3000)):
            with self.assertRaises(ValueError):
                validation.derive(dict(reply(job), **{key: bad}), job)

    def test_restart_requires_all_exact_transfer_counts(self):
        job = scenario(mode="restart")
        self.assertEqual(parse(job.arguments()), job)
        data = reply(job)
        self.assertEqual(validation.derive(data, job)["download_bytes"], 196608)
        for key in tuple(validation.RESTART):
            with self.assertRaises(ValueError):
                validation.derive(dict(data, **{key: 1 if key == "revoke_bytes" else 0}), job)
        with self.assertRaises(ValueError):
            job._replace(scenario="plain").arguments()
