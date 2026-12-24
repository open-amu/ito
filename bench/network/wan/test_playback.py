"""A shaped pair has two independent first frames, never a cached replay."""

import argparse
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3]))

from bench.baseline import redaction, report
from bench.network.playback.layout import MEDIA, META
from bench.network.wan import host, playback, provenance, run, session, summary, validation
from bench.network.wan.scenario import MIB, Request, parse
from bench.network.wan.test_profiles import observe, reply
from bench.network.wan.test_session import IMAGE, REVISION, build, reference

JOB = Request(REVISION, "netem", "managed", MIB, 1, False, "v1")


def evidence(job):
    width = job.piece_bytes
    data = reply(job)
    data = {key: data[key] for key in validation.LINK}
    data.update(piece_bytes=width, sample_bytes=5 * 4096, network_bytes=4 * width,
                sent_bytes=5 * width, held_mask=0, cpu_ns=10, source_cpu_ns=10, disk_writes=100,
                logical_writes=110, total_cpu_ns=20, exiting_cpu_ns=19, peak_rss_bytes=40,
                first_ns=10, seek_ns=20, starts_ns=[10], seeks_ns=[20], elapsed_ns=130,
                tickets_ns=[10, 20, 30, 40, 50], tails_ns=[10, 20, 30, 40, 50],
                stall_ns=120, wrong_bytes=0, stale_wakeups=0, media_digest=list(bytes.fromhex(MEDIA)),
                metainfo_digest=list(bytes.fromhex(META[width, job.playback])))
    if job.mode == "managed":
        proofs = 5 if job.playback != "v1" else 0
        data.update(v1_hashes=0 if job.playback == "v2" else 5, v2_proof_hashes=proofs,
                    v2_leaf_hashes=proofs * (width // 16384), drains=1, drain_ns=1,
                    release_ns=1, read_bytes=6 * width, read_requests=6 * width // 16384,
                    inspections=6, collections=7, window_inspections=[1, 1, 2, 2],
                    window_collections=[1, 1, 3, 2], bytes_after_revoke=0)
    return data


def participant(image, *args):
    job = Request(*args)
    return dict(evidence(job), binary_digest=provenance.binary_digests(build()))


def options(arguments):
    parser = argparse.ArgumentParser()
    run.add_parser(parser.add_subparsers())
    return parser.parse_args(arguments)


class Playback(unittest.TestCase):
    def test_both_paths_cover_all_nine_immutable_layouts(self):
        for (width, protocol) in META:
            for mode in ("bare", "managed"):
                job = JOB._replace(piece_bytes=width, playback=protocol, mode=mode)
                self.assertEqual(parse(job.arguments()), job)
                data = evidence(job)
                result = observe(job, json.dumps(data).encode())
                self.assertEqual(result["held_mask"], 0)
                self.assertTrue(set(data) <= playback.FIELDS | validation.LINK)
                self.assertEqual("drains" in result, mode == "managed")
                self.assertEqual("window_collections" in result, mode == "managed")

    def test_wrong_bytes_stale_windows_and_full_download_substitutions_are_rejected(self):
        for key, bad in (("held_mask", 1), ("held_mask", 16), ("drains", 0), ("media_digest", [0] * 32),
                         ("wrong_bytes", 1), ("stale_wakeups", 1), ("bytes_after_revoke", 1),
                         ("piece_bytes", 4 * MIB), ("metainfo_digest", []), ("extra", "none"),
                         ("network_bytes", 3 * MIB), ("sent_bytes", 65 * MIB), ("sent_bytes", 3 * MIB),
                         ("elapsed_ns", 119), ("tails_ns", [1] * 5), ("seek_ns", 15), ("stall_ns", 150),
                         ("first_ns", True), ("tickets_ns", [0] * 5), ("read_requests", 1),
                         ("inspections", 5), ("collections", 6), ("window_inspections", [1]*6),
                         ("window_collections", [1, 2, 1, 3]), ("window_inspections", [True, 1, 2, 2]),
                         ("v1_hashes", 0), ("release_ns", 0), ("binary_digest", [[1] * 32] * 3)):
            with self.subTest(key=key), self.assertRaises(ValueError):
                observe(JOB, json.dumps(dict(evidence(JOB), **{key: bad})).encode())

    def test_only_single_source_shaped_streams_are_allowed(self):
        for changes in (dict(mode="ceiling"), dict(mode="restart"), dict(peers=4),
                        dict(piece_bytes=32768), dict(playback="http"), dict(scenario="plain")):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                JOB._replace(**changes).validate()

    def test_linux_redaction_accepts_old_archives_but_never_an_unpaired_new_binary(self):
        old = build()
        old["programs"].pop("probe_playback")
        with self.assertRaises(ValueError):
            redaction.inventory(old)
        old["programs"].pop("network_playback")
        redaction.inventory(old)
        with self.assertRaises(ValueError):
            provenance.validate(old, REVISION)
        for field, value in (("libraries", ["/private/lib.so"]), ("sha256", IMAGE[:-1]),
                             ("provenance", False)):
            newer = build()
            newer["programs"]["probe_playback"] = dict(newer["programs"]["probe_playback"],
                                                      **{field: value})
            with self.assertRaises(ValueError):
                redaction.inventory(newer)

    def test_archive_keeps_pair_order_and_skips_b01_throughput_controls(self):
        args = options(["wan", "--image", IMAGE, "--revision", REVISION, "--series", "bounded",
                        "--playback", "v2", "--piece-kib", "16"])
        self.assertEqual(args, options(run.command(args)[2:]))
        with reference(), patch.object(session.check, "execute", side_effect=participant) as trial:
            job = JOB._replace(playback="v2", piece_bytes=16384)
            state = host.Session(job, "bounded", build(), run.command(args))
            self.assertEqual("wan-play-netem-v2-16384", state.group)
            self.assertEqual(state.writes.planned, 34 * 256 * MIB)
            result = session.execute(session.Participants(IMAGE, build(), state), None)
            report.numeric(result, summary.FIELDS)
            self.assertEqual(result["decision"], "observed")
            self.assertEqual(result["percentiles"]["bare"]["offered"], 30)
            self.assertNotIn("p99", result["percentiles"]["managed"]["starts"])
            self.assertEqual(result["p95_ratios"]["seeks"], 1)
            self.assertEqual(trial.call_count, 10)
            self.assertEqual([c.args[3] for c in trial.call_args_list[:4]],
                             ["managed", "bare", "bare", "managed"])

    def test_a_prefetched_seek_is_reported_and_never_dropped(self):
        rows = []
        for delay in (10, 10, 20, 30, 100):
            rows.append({mode: dict(evidence(JOB._replace(mode=mode)), held_mask=8,
                                    first_ns=delay, starts_ns=[delay]) for mode in ("bare", "managed")})
        result = summary.playback(rows, False)
        self.assertEqual(result["decision"], "extend")
        self.assertEqual(result["percentiles"]["managed"]["prefetched_seeks"], 5)
        self.assertEqual(result["percentiles"]["bare"]["starts"], {"p50": 20, "p95": 100})
        with self.assertRaises(ValueError):
            summary.playback(rows, True)
